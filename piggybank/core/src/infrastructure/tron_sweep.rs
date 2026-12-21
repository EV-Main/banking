//! Tron treasury sweep — consolidates user TRC20 deposit balances into the treasury hot wallet.
//!
//! The Tron analogue of [`sweep`](super::sweep): a deposit credits the user's ledger claim, but the
//! USDT physically lands on the user's derived deposit address; this moves it to the treasury that
//! pays withdrawals. A user address holds only USDT, and a TRC20 transfer burns TRX for
//! energy/bandwidth, so a **gas station** (`Uuid::from_u128(1)`) tops the address up with TRX
//! first; the next cycle sweeps the USDT.
//!
//! Idempotency without a nonce. Tron has no nonce, so a re-sign is NOT byte-identical (it gets a
//! fresh ref-block + txID). Two on-chain facts carry safety instead:
//!   - the on-chain **balance is the truth** — once a sweep lands in a block, `account_state` reads
//!     zero USDT and the address drops out, so nothing re-sweeps;
//!   - a double-send cannot double-spend: a second sweep of the same address would move the same
//!     balance, but the first already moved it, so the second fails validation (insufficient
//!     balance) and merely wastes a fee. A short in-memory grace makes even that rare.
//!
//! Residual: an in-memory grace is lost on restart, so a restart in the ~seconds between a sweep's
//! broadcast and its inclusion can cost one reverted (no-double-spend) re-send — an accepted
//! operational cost, like the EVM sweep's stuck-tx residual.
//!
//! Read-mostly and opt-in (`SWEEP_ENABLED`): never touches TigerBeetle, off unless the operator
//! funds the gas station and turns it on. Scope: TRC20 only.

use std::{
	collections::HashMap,
	sync::Mutex,
	time::{Duration, Instant},
};

use evbanking_auth::ServiceTokenSource;
use evbanking_contracts::signer::v1::{SignTrc20TransferRequest, SignTrxTransferRequest, signer_service_client::SignerServiceClient};
use sqlx::PgPool;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use tonic::{Request, transport::Channel};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::{
	config::{TronConfig, TronSweepConfig},
	infrastructure::{
		rails::{self, GAS_STATION, HoldKey, RefusalBackoff, SweepError, read_err, signer_err},
		tron_rpc::{RefBlockParams, TronRpc, TronRpcError},
	},
};

pub struct TronSweep {
	pool: PgPool,
	rpc: TronRpc,
	signer: SignerServiceClient<Channel>,
	service_token: Option<ServiceTokenSource>,
	usdt_contract: String,
	fee_limit: i64,
	config: TronSweepConfig,
	treasury: OnceCell<String>,
	gas_station: OnceCell<String>,
	state: Mutex<SweepState>,
	/// Addresses the signer refused on the merits, each held back with a growing backoff.
	refusals: Mutex<RefusalBackoff>,
}
impl TronSweep {
	pub fn new(pool: PgPool, channel: Channel, service_token: Option<ServiceTokenSource>, tron: &TronConfig, config: TronSweepConfig) -> Self {
		Self {
			pool,
			rpc: TronRpc::new(tron.rpc_url.clone(), tron.api_key.clone(), tron.expiration_secs),
			signer: SignerServiceClient::new(channel),
			service_token,
			usdt_contract: tron.usdt_contract.clone(),
			fee_limit: tron.fee_limit,
			config,
			treasury: OnceCell::new(),
			gas_station: OnceCell::new(),
			state: Mutex::new(SweepState::default()),
			refusals: Mutex::new(RefusalBackoff::default()),
		}
	}

	pub async fn run(self, shutdown: CancellationToken) {
		info!(
			min_usdt = self.config.min_usdt,
			poll_secs = self.config.poll_secs,
			"tron sweep: consolidating TRC20 deposits into the treasury"
		);
		match self.system_wallets().await {
			Ok((treasury, gas_station)) => info!(%treasury, %gas_station, "tron sweep: fund the gas station with TRX — it pays the fee to sweep user USDT into the treasury"),
			_ => warn!("tron sweep: could not resolve the treasury/gas-station addresses yet (will retry each cycle)"),
		}
		rails::poll(
			&shutdown,
			Duration::from_secs(self.config.poll_secs),
			|| self.sweep_once(),
			|err| warn!("tron sweep: cycle failed, retrying next poll: {err}"),
		)
		.await;
		info!("tron sweep: shutdown requested — stopping");
	}

	async fn sweep_once(&self) -> Result<(), SweepError> {
		let (treasury, gas_station) = self.system_wallets().await?;
		for (user_id, address) in rails::deposit_addresses(&self.pool, "trc20").await? {
			// Tron base58 is case-SENSITIVE — matched exactly, never case-folded.
			if address == treasury || address == gas_station {
				continue; // never sweep a system wallet into itself.
			}
			let key = HoldKey::Address(address.clone());
			if self.is_held(&key) {
				continue;
			}
			match self.sweep_address(user_id, &address, &treasury).await {
				Ok(()) => self.release(&key),
				Err(SweepError::SignerRefused { detail, activity_id, key }) => self.hold(key, &detail, activity_id.as_deref()),
				Err(err) => warn!(%address, "tron sweep: address cycle failed (continuing): {err}"),
			}
		}
		Ok(())
	}

	/// Back the refused `key` off after a terminal signer refusal. The FIRST refusal is the
	/// alert — with the custodian's activity id when there is one, so the operator can find it
	/// on the custodian's side — and every later one is the routine note that the hold keeps
	/// growing.
	fn hold(&self, key: HoldKey, detail: &str, activity_id: Option<&str>) {
		let Ok(mut held) = self.refusals.lock() else {
			return;
		};
		let strike = held.strike(key.clone(), Instant::now(), Duration::from_secs(self.config.poll_secs));
		let retry_in_secs = strike.hold.as_secs();
		let activity_id = activity_id.unwrap_or("none");
		if strike.strikes == 1 {
			error!(
				?key,
				activity_id,
				retry_in_secs,
				"tron sweep: signer refused on the merits — address held back with exponential backoff; an activity id means a human must approve it at the custodian: {detail}"
			);
		} else {
			warn!(
				?key,
				activity_id,
				strikes = strike.strikes,
				retry_in_secs,
				"tron sweep: signer refused again — hold extended: {detail}"
			);
		}
	}

	fn is_held(&self, key: &HoldKey) -> bool {
		self.refusals.lock().is_ok_and(|held| held.is_held(key, Instant::now()))
	}

	fn release(&self, key: &HoldKey) {
		if let Ok(mut held) = self.refusals.lock() {
			held.release(key);
		}
	}

	async fn sweep_address(&self, user_id: Uuid, address: &str, treasury: &str) -> Result<(), SweepError> {
		let state = self.rpc.account_state(address).await.map_err(read_err)?;
		let usdt = state.trc20(&self.usdt_contract);
		if usdt < self.config.min_usdt {
			// Drained (consolidation mined, or dust): stamp the credited deposits so the
			// address drops out of the scan until a NEW deposit is credited.
			rails::mark_swept(&self.pool, "trc20", user_id).await?;
			return Ok(());
		}
		// Grace: a sweep we sent moments ago may not be in a block yet, so the balance still reads
		// non-zero — don't sign a second one. After the grace, a still-funded address re-sweeps.
		if self.recently(address, |s| &mut s.recent_sweeps, self.config.poll_secs.max(90)) {
			return Ok(());
		}
		if state.trx < self.config.min_trx_drop_sun {
			// Not enough TRX to pay the transfer's energy/bandwidth — top up, sweep next cycle.
			return self.top_up_gas(address).await;
		}
		let refs = self.rpc.ref_block_params().await.map_err(read_err)?;
		let signed = self.sign_sweep(user_id, address, treasury, usdt, &refs).await?;
		self.mark(address, |s| &mut s.recent_sweeps);
		self.broadcast(&signed, "sweep", address).await;
		Ok(())
	}

	async fn top_up_gas(&self, address: &str) -> Result<(), SweepError> {
		if self.recently(address, |s| &mut s.recent_topups, self.config.topup_grace_secs) {
			return Ok(());
		}
		// The station is ONE key for every address: while the signer refuses it, no address
		// gets a top-up, or each would mint its own pending activity per cycle.
		if self.is_held(&HoldKey::GasStation) {
			return Ok(());
		}
		// The signer resolves the gas-station key from its reserved id, so the address isn't needed.
		let refs = self.rpc.ref_block_params().await.map_err(read_err)?;
		let signed = self.sign_native(address, self.config.min_trx_drop_sun, &refs).await?;
		self.release(&HoldKey::GasStation);
		self.mark(address, |s| &mut s.recent_topups);
		info!(%address, drop_sun = self.config.min_trx_drop_sun, "tron sweep: topping up TRX for a deposit address");
		self.broadcast(&signed, "gas", address).await;
		Ok(())
	}

	async fn sign_sweep(&self, user_id: Uuid, address: &str, treasury: &str, amount: u128, refs: &RefBlockParams) -> Result<String, SweepError> {
		let mut request = Request::new(SignTrc20TransferRequest {
			from_user_id: user_id.to_string(), // the deposit address's owner — the signer holds its key
			network: "trc20".to_owned(),
			token_contract: self.usdt_contract.clone(),
			to_address: treasury.to_owned(),
			amount: amount.to_string(),
			ref_block_bytes: refs.ref_block_bytes.clone(),
			ref_block_hash: refs.ref_block_hash.clone(),
			expiration: refs.expiration,
			timestamp: refs.timestamp,
			fee_limit: self.fee_limit,
		});
		if let Some(token) = &self.service_token {
			request = token.authorize(request);
		}
		let response = self
			.signer
			.clone()
			.sign_trc20_transfer(request)
			.await
			.map_err(|s| {
				super::telemetry::note_signer_error("sweep", address, s.message());
				signer_err(format!("sweep {address}"), HoldKey::Address(address.to_owned()), &s)
			})?
			.into_inner();
		Ok(response.signed_tx)
	}

	async fn sign_native(&self, to: &str, amount: u128, refs: &RefBlockParams) -> Result<String, SweepError> {
		let mut request = Request::new(SignTrxTransferRequest {
			from_user_id: GAS_STATION.to_string(),
			network: "trc20".to_owned(),
			to_address: to.to_owned(),
			amount: amount.to_string(),
			ref_block_bytes: refs.ref_block_bytes.clone(),
			ref_block_hash: refs.ref_block_hash.clone(),
			expiration: refs.expiration,
			timestamp: refs.timestamp,
		});
		if let Some(token) = &self.service_token {
			request = token.authorize(request);
		}
		let response = self
			.signer
			.clone()
			.sign_trx_transfer(request)
			.await
			.map_err(|s| {
				super::telemetry::note_signer_error("gas top-up", "gas-station", s.message());
				signer_err(format!("gas top-up {to}"), HoldKey::GasStation, &s)
			})?
			.into_inner();
		Ok(response.signed_tx)
	}

	/// Broadcast a signed transaction, classifying the outcome per-address (never fails the whole
	/// cycle): a duplicate is benign, a sender out of funds is a loud alert (fund the gas station /
	/// treasury), a transport blip retries next cycle.
	async fn broadcast(&self, signed_tx_hex: &str, kind: &str, address: &str) {
		match self.rpc.broadcast_hex(signed_tx_hex).await {
			Ok(txid) => info!(%txid, kind, %address, "tron sweep: broadcast transaction"),
			Err(TronRpcError::Transport(detail)) => warn!(kind, %address, "tron sweep: transport error (retry next cycle): {detail}"),
			Err(TronRpcError::Rpc(msg)) if is_idempotent(&msg) => info!(kind, %address, reason = %msg, "tron sweep: transaction already in flight — idempotent"),
			Err(TronRpcError::Rpc(msg)) if is_insufficient(&msg) => error!(kind, %address, "tron sweep: SENDER OUT OF FUNDS — fund the gas station (TRX) / treasury: {msg}"),
			Err(TronRpcError::Rpc(msg)) => warn!(kind, %address, "tron sweep: node rejected the transaction: {msg}"),
		}
	}

	async fn system_wallets(&self) -> Result<(String, String), SweepError> {
		rails::system_wallets(&self.treasury, &self.gas_station, &self.signer, self.service_token.as_ref(), "trc20").await
	}

	/// True if `select` last fired for `address` within `grace_secs` — a best-effort in-memory
	/// dedup so we don't pile a second top-up / sweep onto an address while the first is landing.
	fn recently(&self, address: &str, select: impl Fn(&mut SweepState) -> &mut HashMap<String, Instant>, grace_secs: u64) -> bool {
		let mut state = match self.state.lock() {
			Ok(state) => state,
			Err(_) => return false,
		};
		select(&mut state).get(address).is_some_and(|at| at.elapsed() < Duration::from_secs(grace_secs))
	}

	fn mark(&self, address: &str, select: impl Fn(&mut SweepState) -> &mut HashMap<String, Instant>) {
		if let Ok(mut state) = self.state.lock() {
			select(&mut state).insert(address.to_owned(), Instant::now());
		}
	}
}

#[derive(Default)]
struct SweepState {
	/// Last time TRX was topped up to an address (grace against piling on while it confirms).
	recent_topups: HashMap<String, Instant>,
	/// Last time a USDT sweep was sent from an address (grace against a second sweep before the
	/// first lands and zeroes the balance).
	recent_sweeps: HashMap<String, Instant>,
}

/// Node responses meaning our transaction is already accounted for — a re-send is a no-op.
fn is_idempotent(msg: &str) -> bool {
	let m = msg.to_uppercase();
	m.contains("DUP_TRANSACTION") || m.contains("ALREADY EXISTS") || m.contains("ALREADY KNOWN")
}

/// The sender can't cover the transfer or its fee — fund the gas station / treasury.
fn is_insufficient(msg: &str) -> bool {
	let m = msg.to_lowercase();
	m.contains("balance is not sufficient") || m.contains("insufficient") || m.contains("out_of_energy") || m.contains("out of energy")
}

#[cfg(test)]
mod tests {
	use super::{is_idempotent, is_insufficient};

	#[test]
	fn classifies_broadcast_responses() {
		assert!(is_idempotent("DUP_TRANSACTION_ERROR: dup transaction"));
		assert!(!is_idempotent("CONTRACT_VALIDATE_ERROR: balance is not sufficient"));
		assert!(is_insufficient("CONTRACT_VALIDATE_ERROR: balance is not sufficient"));
		assert!(is_insufficient("account does not have enough energy(OUT_OF_ENERGY)"));
		assert!(!is_insufficient("DUP_TRANSACTION_ERROR"));
	}
}
