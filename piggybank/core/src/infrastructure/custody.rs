//! Custody adapters — the relay's "broadcast this withdrawal" seam.
//!
//! [`StubCustody`] is the no-op stand-in (an operator settles manually). [`ChainCustody`]
//! is the real one: it signs the withdrawal's ERC-20 transfer via the signer (the key never
//! leaves there) and broadcasts it to the EVM chain. **Crash-safety / no double-spend:** the signed
//! transaction is persisted (`withdrawal_broadcasts`, keyed by `withdrawal_id`) BEFORE it is
//! sent, so an at-least-once relay re-delivery re-broadcasts the SAME bytes (same nonce)
//! rather than signing a new one — a withdrawal can never go out twice under two nonces.
//!
//! Scope: the EVM rails — one [`ChainCustody`] instance per rail (BEP20, Polygon), each carrying its
//! own `network` so their persisted nonce sequences and treasury keys stay disjoint. The token's
//! on-chain decimals differ (BEP20 18-dp, Polygon 6-dp); the balance edge normalizes via
//! [`Usdt::from_onchain`]. The on-chain SETTLE (reducing the ledger's rail custody) is a separate
//! step — an operator's `SettleWithdrawal` (or the confirmation watcher) on the mined
//! transaction; this adapter only gets the bytes onto the chain.
//!
//! **Gas-price spikes are transient, not refusals.** The node's `eth_gasPrice` quote is checked
//! against the hub's own per-rail ceiling (`EvmConfig::max_gas_price_gwei`) BEFORE the treasury
//! read or the signer call: above it, the broadcast reports `Unavailable`, which the relay retries
//! from the same `seq` on its next pass (see `relay.rs`) — the spike passes on its own. Only a
//! quote that clears the hub's ceiling reaches the signer's fee budget; a signer refusal there is
//! a policy verdict and stays a park, which is why the hub's ceiling must not exceed the signer's.

use std::{collections::HashMap, sync::Arc};

use async_trait::async_trait;
use domain::{
	architecture::Gateway,
	money::{Network, TxRef, Usdt},
};
use evbanking_auth::ServiceTokenSource;
use evbanking_contracts::signer::v1::{SignErc20TransferRequest, signer_service_client::SignerServiceClient};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::OnceCell;
use tonic::{Request, transport::Channel};
use tracing::{info, warn};
use uuid::Uuid;

/// Wei per gwei — the operator configures the gas-price ceiling in gwei, the node quotes wei.
const WEI_PER_GWEI: u128 = 1_000_000_000;

/// How far before a withdrawal's `created_at` the forgotten-send scan still looks: the
/// database's clock and the chain's block timestamps are not the same clock.
const CLOCK_SKEW_SECS: u64 = 300;

use crate::{
	config::EvmConfig,
	infrastructure::{
		evm_rpc::{EvmRpc, RpcError, TRANSFER_TOPIC, address_from_topic, hex_to_u64, pad_topic, word_to_u128},
		rails::{self, GAS_STATION},
	},
	ports::custody::{BroadcastRequest, Custody, CustodyError, GasRunway, InboundTransfer, TreasuryFunding, format_native_units},
};

/// No-op custody: logs and returns success. An operator supplies the real on-chain tx ref
/// later via `BalanceService.SettleWithdrawal`. Used when BSC is unconfigured.
pub struct StubCustody;

impl Gateway for StubCustody {}

#[async_trait]
impl Custody for StubCustody {
	async fn broadcast(&self, request: &BroadcastRequest) -> Result<(), CustodyError> {
		info!(
			withdrawal_id = %request.withdrawal_id,
			network = %request.network,
			address = request.address.as_str(),
			amount = %request.amount,
			"stub custody: pretending to broadcast a withdrawal (no real chain); awaiting operator settle/fail"
		);
		Ok(())
	}
}

/// Routes each withdrawal to the per-rail custody adapter registered for its network. The relay
/// holds a single `Arc<dyn Custody>`; this is that one — it fans out by `request.network`, so each
/// chain's adapter ([`ChainCustody`] for the EVM rails BEP20/Polygon, and the TRC20/TON equivalents)
/// stays single-rail and never has to know about the others. A network with no registered adapter falls through to
/// `fallback` (the [`StubCustody`]), so an unwired rail behaves like unconfigured custody — an
/// operator settles it manually — rather than hard-rejecting a real withdrawal.
pub struct MultiChainCustody {
	by_network: HashMap<Network, Arc<dyn Custody>>,
	fallback: Arc<dyn Custody>,
}

impl MultiChainCustody {
	pub fn new(by_network: HashMap<Network, Arc<dyn Custody>>, fallback: Arc<dyn Custody>) -> Self {
		Self { by_network, fallback }
	}
}

impl Gateway for MultiChainCustody {}

#[async_trait]
impl Custody for MultiChainCustody {
	async fn broadcast(&self, request: &BroadcastRequest) -> Result<(), CustodyError> {
		self.by_network.get(&request.network).unwrap_or(&self.fallback).broadcast(request).await
	}

	async fn treasury_liquidity(&self, network: Network) -> Result<Option<Usdt>, CustodyError> {
		// An unwired rail has no chain view (`None`) — it must behave like the stub
		// (operator-settled), not report a zero that would freeze its dispatches.
		match self.by_network.get(&network) {
			Some(adapter) => adapter.treasury_liquidity(network).await,
			None => Ok(None),
		}
	}

	async fn deposit_address_liquidity(&self, network: Network) -> Result<Option<Usdt>, CustodyError> {
		match self.by_network.get(&network) {
			Some(adapter) => adapter.deposit_address_liquidity(network).await,
			None => Ok(None),
		}
	}

	async fn treasury_gas_runway(&self, network: Network) -> Result<Option<GasRunway>, CustodyError> {
		match self.by_network.get(&network) {
			Some(adapter) => adapter.treasury_gas_runway(network).await,
			None => Ok(None),
		}
	}

	async fn inbound_transfer(&self, network: Network, tx_ref: &TxRef) -> Result<Option<InboundTransfer>, CustodyError> {
		match self.by_network.get(&network) {
			// A rail with no adapter cannot prove anything, so it credits nothing by hand.
			Some(adapter) => adapter.inbound_transfer(network, tx_ref).await,
			None => Ok(None),
		}
	}

	async fn treasury_funding(&self, network: Network) -> Result<Option<TreasuryFunding>, CustodyError> {
		match self.by_network.get(&network) {
			Some(adapter) => adapter.treasury_funding(network).await,
			None => Ok(None),
		}
	}
}

/// Real EVM custody (BEP20 / Polygon): sign via the signer's treasury key, broadcast via the
/// node. One instance per EVM rail — `network` scopes its persisted nonce sequence and deposit
/// addresses so the two EVM rails never share a nonce space or a treasury key.
pub struct ChainCustody {
	network: Network,
	pool: PgPool,
	rpc: EvmRpc,
	/// `eth_getLogs` goes where the deposit scan sends it (`logs_rpc_url`, else `rpc_url`).
	logs_rpc: EvmRpc,
	max_block_range: u64,
	signer: SignerServiceClient<Channel>,
	service_token: Option<ServiceTokenSource>,
	chain_id: u64,
	usdt_contract: String,
	gas_limit: u64,
	/// The hub's ceiling on the node's gas-price quote, in wei (see [`gas_price_within_ceiling`]).
	max_gas_price_wei: u128,
	/// Blocks a transfer must be buried under before it counts. Shared with the deposit
	/// scan so a hand-verified arrival is held to the same reorg safety as a scanned one.
	confirmations: u64,
	/// The treasury hot wallet's address (the withdrawal source), resolved once via the
	/// signer and cached. Funds — USDT to send, and native coin (BNB/POL) for gas — are
	/// deposited here out-of-band.
	treasury_address: OnceCell<String>,
	/// The sweep gas-station's address, resolved once for the operator funding view.
	gas_station_address: OnceCell<String>,
}

impl ChainCustody {
	pub fn new(pool: PgPool, evm: &EvmConfig, signer: SignerServiceClient<Channel>, service_token: Option<ServiceTokenSource>) -> Self {
		Self {
			network: evm.network,
			pool,
			rpc: EvmRpc::new(evm.rpc_url.clone()),
			logs_rpc: EvmRpc::new(evm.logs_rpc_url.clone().unwrap_or_else(|| evm.rpc_url.clone())),
			max_block_range: evm.max_block_range.max(1),
			signer,
			service_token,
			chain_id: evm.chain_id,
			usdt_contract: evm.usdt_contract.clone(),
			gas_limit: evm.gas_limit,
			max_gas_price_wei: u128::from(evm.max_gas_price_gwei) * WEI_PER_GWEI,
			confirmations: evm.confirmations,
			treasury_address: OnceCell::new(),
			gas_station_address: OnceCell::new(),
		}
	}

	/// The treasury's on-chain address for this rail, resolved once via `ProvisionAddress` (the
	/// reserved nil user id) and cached. A transient failure leaves the cell empty so a later call
	/// retries. Public so the composition root can resolve + log it at boot — the operator funds
	/// this address out-of-band (USDT for liquidity, native coin for gas) before withdrawals settle.
	pub async fn treasury_address(&self) -> Result<String, CustodyError> {
		self.treasury_address
			.get_or_try_init(|| async {
				let address = rails::custody_address(&self.signer, self.service_token.as_ref(), self.network.as_str(), Uuid::nil(), "treasury").await?;
				info!(treasury = %address, network = %self.network, "chain custody: treasury hot wallet — fund it with USDT (liquidity) + native gas");
				Ok(address)
			})
			.await
			.cloned()
	}

	/// The sweep gas-station's address, resolved once via `ProvisionAddress` (the
	/// reserved [`GAS_STATION`] id) and cached — read-only, for the funding view.
	pub async fn gas_station_address(&self) -> Result<String, CustodyError> {
		self.gas_station_address
			.get_or_try_init(|| rails::custody_address(&self.signer, self.service_token.as_ref(), self.network.as_str(), GAS_STATION, "gas-station"))
			.await
			.cloned()
	}

	/// This withdrawal's broadcast row, if any: `Some(Some(raw_tx))` a send we signed,
	/// `Some(None)` an adopted one whose bytes we never held.
	async fn stored_tx(&self, withdrawal_id: Uuid) -> Result<Option<Option<String>>, CustodyError> {
		sqlx::query_scalar::<_, Option<String>>("SELECT raw_tx FROM withdrawal_broadcasts WHERE withdrawal_id = $1 AND network = $2")
			.bind(withdrawal_id)
			.bind(self.network.as_str())
			.fetch_optional(&self.pool)
			.await
			.map_err(db_unavailable)
	}

	/// `false` when another delivery stored its row first — then THAT row is the broadcast.
	async fn store_tx(&self, withdrawal_id: Uuid, nonce: Option<u64>, raw_tx: Option<&str>, tx_hash: &str) -> Result<bool, CustodyError> {
		let stored = sqlx::query("INSERT INTO withdrawal_broadcasts (withdrawal_id, network, nonce, raw_tx, tx_hash) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (withdrawal_id) DO NOTHING")
			.bind(withdrawal_id)
			.bind(self.network.as_str())
			.bind(nonce.map(|n| n as i64))
			.bind(raw_tx)
			.bind(tx_hash)
			.execute(&self.pool)
			.await
			.map_err(db_unavailable)?;
		Ok(stored.rows_affected() == 1)
	}

	/// Re-send whatever row this withdrawal has: a signed one's bytes again, an adopted one
	/// nothing (it is mined; the watcher settles it).
	async fn resend(&self, withdrawal_id: Uuid) -> Result<(), CustodyError> {
		match self.stored_tx(withdrawal_id).await? {
			Some(Some(raw_tx)) => self.submit(&raw_tx, true).await,
			Some(None) => Ok(()),
			None => Err(CustodyError::Unavailable(format!("broadcast row for {withdrawal_id} vanished between insert and read"))),
		}
	}

	/// A mined treasury transfer of exactly this withdrawal's (address, amount) since it was
	/// created, owned by no other withdrawal: the send a Postgres restore from before the
	/// broadcast forgot. Scans back from head one `max_block_range` window at a time, so a
	/// fresh withdrawal costs a window or two. A scan that cannot finish is `Unavailable`:
	/// sending while unable to rule out a send is the double payout this exists to stop.
	async fn forgotten_send(&self, treasury: &str, request: &BroadcastRequest) -> Result<Option<String>, CustodyError> {
		let created: i64 = sqlx::query_scalar("SELECT extract(epoch FROM created_at)::bigint FROM withdrawals WHERE id = $1")
			.bind(request.withdrawal_id)
			.fetch_optional(&self.pool)
			.await
			.map_err(db_unavailable)?
			.ok_or_else(|| CustodyError::Rejected(format!("withdrawal {} has no row", request.withdrawal_id)))?;
		let floor = (created as u64).saturating_sub(CLOCK_SKEW_SECS);
		let amount = onchain_transfer_amount(self.network, request.amount)?;
		let from_topic = pad_topic(&treasury.to_lowercase());
		let to_topic = pad_topic(&request.address.as_str().to_lowercase());
		let mut to = self.rpc.block_number().await.map_err(read_err)?;
		loop {
			let from = to.saturating_sub(self.max_block_range - 1);
			let logs = self
				.logs_rpc
				.logs(&self.usdt_contract, from, to, &[TRANSFER_TOPIC, &from_topic, &to_topic])
				.await
				.map_err(read_err)?;
			for log in logs {
				if log.get("data").and_then(Value::as_str).and_then(word_to_u128) != Some(amount) {
					continue;
				}
				let hash = log
					.get("transactionHash")
					.and_then(Value::as_str)
					.ok_or_else(|| CustodyError::Unavailable("eth_getLogs: a log without transactionHash".to_owned()))?
					.to_lowercase();
				let owned: bool =
					sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM withdrawal_broadcasts WHERE lower(tx_hash) = $1) OR EXISTS (SELECT 1 FROM withdrawals WHERE lower(tx_ref) = $1)")
						.bind(&hash)
						.fetch_one(&self.pool)
						.await
						.map_err(db_unavailable)?;
				if !owned {
					return Ok(Some(hash));
				}
			}
			if from == 0 || self.logs_rpc.block_timestamp(from).await.map_err(read_err)? < floor {
				return Ok(None);
			}
			to = from - 1;
		}
	}

	/// Forget the stored tx for a withdrawal whose FIRST send the node synchronously
	/// rejected: those bytes never entered any mempool, so freeing its nonce is safe —
	/// keeping the row would gap the sequence at that nonce and queue every later
	/// withdrawal behind a slot nothing will ever fill. Only legal on the fresh path;
	/// a rebroadcast's earlier attempt may have propagated, so its row must stay.
	async fn discard_tx(&self, withdrawal_id: Uuid) -> Result<(), CustodyError> {
		sqlx::query("DELETE FROM withdrawal_broadcasts WHERE withdrawal_id = $1 AND network = $2")
			.bind(withdrawal_id)
			.bind(self.network.as_str())
			.execute(&self.pool)
			.await
			.map_err(db_unavailable)?;
		Ok(())
	}

	/// On-chain Read-First before a nonce is allocated or anything is signed: the treasury
	/// must hold the USDT to send AND the native coin (BNB/POL) to pay the gas. The ledger's
	/// rail-liquidity check reads TigerBeetle — accounting, not the hot wallet's real balances
	/// (a lagging sweep or an out-of-band spend desyncs them) — and letting the node discover the
	/// shortfall at broadcast would reject AFTER a nonce was allocated. A shortfall parks
	/// (`Rejected`) rather than retries: an unbounded retry would wedge the single-worker
	/// drain behind an underfunded rail, freezing every other money movement. `request.amount`
	/// is canonical base units; the on-chain balance is normalized to the same via `from_onchain`
	/// so an 18-dp (BEP20) and a 6-dp (Polygon) rail compare like-for-like.
	async fn ensure_treasury_funded(&self, treasury: &str, request: &BroadcastRequest, gas_price: u128) -> Result<(), CustodyError> {
		let raw = self.rpc.erc20_balance(&self.usdt_contract, treasury).await.map_err(read_err)?;
		let usdt = Usdt::from_onchain(self.network, raw).map_err(|e| CustodyError::Unavailable(format!("treasury USDT balance not representable: {e}")))?;
		if usdt < request.amount {
			return Err(CustodyError::Rejected(format!(
				"treasury underfunded on-chain: {} < {} needed (canonical base units)",
				usdt.base_units(),
				request.amount.base_units()
			)));
		}
		let native = self.rpc.native_balance(treasury).await.map_err(read_err)?;
		let gas = u128::from(self.gas_limit).saturating_mul(gas_price);
		if native < gas {
			return Err(CustodyError::Rejected(format!("treasury gas underfunded on-chain: {native} wei < {gas} needed")));
		}
		Ok(())
	}

	/// The next nonce for the treasury: the max of the chain's pending count and one past the
	/// highest nonce we've already assigned — monotonic even if a public node lags, and it
	/// catches up to the chain after a restart. Scoped to this rail's `network` so the two EVM
	/// rails' nonce sequences (and the seqno values other rails store in the shared `nonce`
	/// column) never bleed into each other.
	async fn next_nonce(&self, treasury: &str) -> Result<u64, CustodyError> {
		let chain = self.rpc.pending_nonce(treasury).await.map_err(read_err)?;
		let local_max: Option<i64> = sqlx::query_scalar("SELECT MAX(nonce) FROM withdrawal_broadcasts WHERE network = $1")
			.bind(self.network.as_str())
			.fetch_one(&self.pool)
			.await
			.map_err(db_unavailable)?;
		let local_next = local_max.map(|n| n as u64 + 1).unwrap_or(0);
		Ok(chain.max(local_next))
	}

	/// Sign the withdrawal's USDT transfer from the treasury key via the signer (the signer
	/// resolves the treasury key itself from the empty `from_user_id`).
	async fn sign(&self, request: &BroadcastRequest, nonce: u64, gas_price: u128) -> Result<(String, String), CustodyError> {
		let onchain_amount = onchain_transfer_amount(self.network, request.amount)?;
		let mut signer_request = Request::new(SignErc20TransferRequest {
			from_user_id: String::new(), // empty ⇒ treasury hot wallet
			network: self.network.as_str().to_owned(),
			token_contract: self.usdt_contract.clone(),
			to_address: request.address.as_str().to_owned(),
			amount: onchain_amount.to_string(),
			chain_id: self.chain_id,
			nonce,
			gas_price: gas_price.to_string(),
			gas_limit: self.gas_limit,
		});
		if let Some(token) = &self.service_token {
			signer_request = token.authorize(signer_request);
		}
		let response = self.signer.clone().sign_erc20_transfer(signer_request).await.map_err(|s| {
			super::telemetry::note_signer_error("withdrawal", "treasury", s.message());
			match s.code() {
				tonic::Code::Unavailable | tonic::Code::DeadlineExceeded => CustodyError::Unavailable(format!("signer: {}", s.message())),
				_ => CustodyError::Rejected(format!("signer: {}", s.message())),
			}
		})?;
		let response = response.into_inner();
		Ok((response.raw_tx, response.tx_hash))
	}

	/// Submit a raw transaction. `rebroadcast` marks a re-send of a previously stored tx,
	/// where "nonce too low" means our tx already mined (idempotent success) rather than a
	/// stale-nonce failure on a fresh send.
	async fn submit(&self, raw_tx: &str, rebroadcast: bool) -> Result<(), CustodyError> {
		match self.rpc.send_raw_transaction(raw_tx).await {
			Ok(tx_hash) => {
				info!(%tx_hash, rebroadcast, "chain custody: broadcast withdrawal transaction");
				Ok(())
			}
			// Nothing reached the chain — retry from the same stored tx.
			Err(RpcError::Transport(detail)) => Err(CustodyError::Unavailable(detail)),
			// Already in the mempool — sending the same signed bytes again is a no-op success.
			Err(RpcError::Rpc(msg)) if already_accepted(&msg) => {
				info!(reason = %msg, "chain custody: transaction already submitted — idempotent");
				Ok(())
			}
			// A re-broadcast whose tx already mined reports "nonce too low" — success.
			Err(RpcError::Rpc(msg)) if rebroadcast && msg.to_lowercase().contains("nonce too low") => {
				info!(reason = %msg, "chain custody: stored transaction already mined — idempotent");
				Ok(())
			}
			// A genuine rejection (bad tx, insufficient funds/gas) — park for intervention.
			Err(RpcError::Rpc(msg)) => {
				warn!(reason = %msg, "chain custody: node rejected the transaction — parking");
				Err(CustodyError::Rejected(msg))
			}
		}
	}
}

impl Gateway for ChainCustody {}

#[async_trait]
impl Custody for ChainCustody {
	async fn broadcast(&self, request: &BroadcastRequest) -> Result<(), CustodyError> {
		debug_assert!(
			request.network == self.network,
			"ChainCustody for {} must not be routed a {} withdrawal",
			self.network,
			request.network
		);
		// Idempotent: if we already signed+stored a transaction for this withdrawal, re-send
		// THOSE exact bytes rather than signing a new one (no second nonce can ever go out).
		if self.stored_tx(request.withdrawal_id).await?.is_some() {
			return self.resend(request.withdrawal_id).await;
		}

		let treasury = self.treasury_address().await?;
		// No row can also mean a restore took it back while the chain kept the send.
		if let Some(tx_hash) = self.forgotten_send(&treasury, request).await? {
			warn!(withdrawal_id = %request.withdrawal_id, %tx_hash, "chain custody: the chain already carries this withdrawal's transfer with no broadcast row — adopting it, signing nothing");
			if !self.store_tx(request.withdrawal_id, None, None, &tx_hash).await? {
				return self.resend(request.withdrawal_id).await;
			}
			return Ok(());
		}
		let gas_price = self.rpc.gas_price().await.map_err(read_err)?;
		// A spike above the hub's ceiling is transient: retry on a later pass rather than
		// letting the signer's fee budget turn a market condition into a park. Checked before
		// the treasury read so a spike does not also read as "gas underfunded" (a park).
		gas_price_within_ceiling(self.network, gas_price, self.max_gas_price_wei)?;
		// Balance Read-First BEFORE the nonce exists — an underfunded treasury parks the
		// withdrawal without ever burning a slot in the nonce sequence.
		self.ensure_treasury_funded(&treasury, request, gas_price).await?;
		let nonce = self.next_nonce(&treasury).await?;
		let (raw_tx, tx_hash) = self.sign(request, nonce, gas_price).await?;

		// Persist BEFORE broadcasting — a crash after this re-broadcasts THIS tx (same nonce),
		// never a freshly-signed one with a different nonce. A concurrent delivery that stored
		// first owns the broadcast; ours was never sent and goes nowhere.
		if !self.store_tx(request.withdrawal_id, Some(nonce), Some(&raw_tx), &tx_hash).await? {
			return self.resend(request.withdrawal_id).await;
		}
		match self.submit(&raw_tx, false).await {
			// The node synchronously refused a first-ever send: nothing entered the mempool,
			// so free the nonce before parking — otherwise the sequence gaps at this slot and
			// every later withdrawal signs above a hole nothing will ever fill.
			Err(err @ CustodyError::Rejected(_)) => {
				if let Err(discard) = self.discard_tx(request.withdrawal_id).await {
					warn!(withdrawal_id = %request.withdrawal_id, "chain custody: could not free the rejected tx's nonce (manual gap repair needed): {discard}");
				}
				Err(err)
			}
			other => other,
		}
	}

	async fn treasury_liquidity(&self, _network: Network) -> Result<Option<Usdt>, CustodyError> {
		let treasury = self.treasury_address().await?;
		let raw = self.rpc.erc20_balance(&self.usdt_contract, &treasury).await.map_err(read_err)?;
		// Scale the on-chain raw balance into canonical 18-dp base units per this rail's token
		// precision — BEP20 USDT is 18-dp (1:1), Polygon USDT is 6-dp (×10^12). Using
		// `from_base_units` here would over-count a 6-dp rail's treasury by 10^12. An overflow
		// (absurd for a real balance) degrades to an Err → the dispatch gate treats it as
		// "no chain view" and stays conservative (queues), never a wrong dispatch.
		let usdt = Usdt::from_onchain(self.network, raw).map_err(|e| CustodyError::Unavailable(format!("treasury USDT balance not representable: {e}")))?;
		Ok(Some(usdt))
	}

	/// Read the transfer a `txhash:logIndex` reference names, and prove it before returning it.
	///
	/// Every check here exists because the caller is an operator typing into a form, so each
	/// one is a way an invented reference could otherwise become money: the transaction must
	/// be mined and NOT reverted (a reverted transfer moved nothing); the named log must
	/// belong to **this rail's** USDT contract (or anyone could credit themselves with a token
	/// they minted); it must actually be a `Transfer` (a token's other events carry different
	/// operands in the same slots); and it must be buried under the rail's confirmation depth,
	/// so a reorg cannot un-happen what we just booked.
	async fn inbound_transfer(&self, _network: Network, tx_ref: &TxRef) -> Result<Option<InboundTransfer>, CustodyError> {
		let Some((tx_hash, log_index)) = split_evm_tx_ref(tx_ref.as_str()) else {
			return Ok(None);
		};
		let Some((receipt, logs)) = self.rpc.transaction_receipt_logs(&tx_hash).await.map_err(read_err)? else {
			return Ok(None); // not mined — nothing to credit yet
		};
		if !receipt.success {
			return Ok(None);
		}
		let head = self.rpc.block_number().await.map_err(read_err)?;
		if head.saturating_sub(receipt.block_number) < self.confirmations {
			return Ok(None);
		}
		let Some(log) = logs.iter().find(|log| log.get("logIndex").and_then(Value::as_str).and_then(hex_to_u64) == Some(log_index)) else {
			return Ok(None);
		};
		let is_our_usdt = log
			.get("address")
			.and_then(Value::as_str)
			.is_some_and(|address| address.eq_ignore_ascii_case(&self.usdt_contract));
		let topics = log.get("topics").and_then(Value::as_array).cloned().unwrap_or_default();
		let is_transfer = topics.first().and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case(TRANSFER_TOPIC));
		if !is_our_usdt || !is_transfer || topics.len() < 3 {
			return Ok(None);
		}
		let (Some(from), Some(to), Some(raw)) = (
			topics[1].as_str().and_then(address_from_topic),
			topics[2].as_str().and_then(address_from_topic),
			log.get("data").and_then(Value::as_str).and_then(word_to_u128),
		) else {
			return Ok(None);
		};
		let amount = Usdt::from_onchain(self.network, raw).map_err(|e| CustodyError::Unavailable(format!("transfer amount not representable: {e}")))?;
		Ok(Some(InboundTransfer { from, to, amount }))
	}

	/// Native balance ÷ the cost of one withdrawal at the CURRENT gas price — the same
	/// `gas_limit × gas_price` product `ensure_treasury_funded` compares against, so a
	/// reported `0` is exactly the balance at which the next broadcast parks. Re-reads the
	/// price each call rather than caching it: on Polygon it moves by multiples within an
	/// hour, and a stale price would understate the cliff precisely when gas is spiking.
	async fn treasury_gas_runway(&self, _network: Network) -> Result<Option<GasRunway>, CustodyError> {
		let treasury = self.treasury_address().await?;
		let balance = self.rpc.native_balance(&treasury).await.map_err(read_err)?;
		let per_withdrawal = u128::from(self.gas_limit).saturating_mul(self.rpc.gas_price().await.map_err(read_err)?);
		// A zero price is not a free chain, it is a node answering nonsense; refuse to divide
		// by it and report no view rather than an infinite runway.
		if per_withdrawal == 0 {
			return Ok(None);
		}
		Ok(Some(GasRunway {
			treasury,
			balance,
			per_withdrawal,
			decimals: 18,
		}))
	}

	/// Sums `balanceOf` across every derived deposit address on this rail. Sequential on
	/// purpose: the free endpoints this runs against rate-limit a burst, and the caller is an
	/// hourly reconciliation, not a request. A single address failing fails the whole sum —
	/// a partial total would read as a shortfall and raise a false alarm about missing money.
	async fn deposit_address_liquidity(&self, _network: Network) -> Result<Option<Usdt>, CustodyError> {
		let addresses: Vec<String> = sqlx::query_scalar("SELECT address FROM user_deposit_addresses WHERE network = $1 AND address_kind = 'derived'")
			.bind(self.network.as_str())
			.fetch_all(&self.pool)
			.await
			.map_err(db_unavailable)?;
		let mut raw_total: u128 = 0;
		for address in &addresses {
			let raw = self.rpc.erc20_balance(&self.usdt_contract, address).await.map_err(read_err)?;
			raw_total = raw_total
				.checked_add(raw)
				.ok_or_else(|| CustodyError::Unavailable("deposit-address balance total overflowed".to_owned()))?;
		}
		let usdt = Usdt::from_onchain(self.network, raw_total).map_err(|e| CustodyError::Unavailable(format!("deposit-address USDT total not representable: {e}")))?;
		Ok(Some(usdt))
	}

	async fn treasury_funding(&self, network: Network) -> Result<Option<TreasuryFunding>, CustodyError> {
		let address = self.treasury_address().await?;
		// Balance reads degrade to None (the address alone is still fundable); only an
		// address-resolution failure errors — the rail is then genuinely unavailable.
		let onchain_usdt = self.treasury_liquidity(network).await.ok().flatten();
		let onchain_gas = self.rpc.native_balance(&address).await.ok().map(|wei| format_native_units(wei, 18));
		// The gas station rides along best-effort: it must be visible on the treasury
		// screen so the operator funds the RIGHT wallet, but its failure must never
		// hide the treasury view itself.
		let gas_station_address = self.gas_station_address().await.ok();
		let gas_station_gas = match &gas_station_address {
			Some(gas_station) => self.rpc.native_balance(gas_station).await.ok().map(|wei| format_native_units(wei, 18)),
			None => None,
		};
		Ok(Some(TreasuryFunding {
			address,
			onchain_usdt,
			onchain_gas,
			gas_station_address,
			gas_station_gas,
		}))
	}
}

/// The raw on-chain ERC-20 `transfer` value for a canonical withdrawal amount on `network`.
/// The signer uses this integer VERBATIM (it does NOT rescale by decimals), so the canonical
/// 18-dp amount must be scaled DOWN to the token's on-chain precision here: 1:1 for BEP20 (18-dp),
/// ÷10^12 for Polygon (6-dp). Sending `base_units()` on a 6-dp rail would transfer 10^12× too much
/// (an on-chain revert that wedges the nonce). Sub-precision dust — never representable at the
/// chain's precision — is rejected (the withdrawal policy already bars it at request time).
fn onchain_transfer_amount(network: Network, amount: Usdt) -> Result<u128, CustodyError> {
	amount
		.to_onchain(network)
		.map_err(|e| CustodyError::Rejected(format!("withdrawal amount not representable on {network}: {e}")))
}

/// Split an EVM arrival reference into `(txhash, logIndex)`. The watcher mints exactly this
/// shape, so a hand-typed reference and a scanned one collapse onto the same idempotency key
/// instead of crediting the same transfer twice under two spellings.
fn split_evm_tx_ref(tx_ref: &str) -> Option<(String, u64)> {
	let (hash, index) = tx_ref.rsplit_once(':')?;
	let hash = hash.trim();
	if !hash.starts_with("0x") || hash.len() != 66 || !hash[2..].bytes().all(|b| b.is_ascii_hexdigit()) {
		return None;
	}
	Some((hash.to_lowercase(), index.trim().parse().ok()?))
}

/// The withdrawal gas-price pre-check: a node quote above the hub's ceiling is a market
/// spike — `Unavailable`, so the relay retries from the same `seq` on its next pass and the
/// withdrawal resumes by itself once the spike passes. A quote AT the ceiling is fine (the
/// signer's own budget is inclusive too). Without this, the spike would reach the signer and
/// come back as `PermissionDenied` → `Rejected` → parked until a manual unpark (#370).
fn gas_price_within_ceiling(network: Network, quoted_wei: u128, ceiling_wei: u128) -> Result<(), CustodyError> {
	if quoted_wei <= ceiling_wei {
		return Ok(());
	}
	Err(CustodyError::Unavailable(format!(
		"gas price {} gwei above the hub's ceiling {} gwei on {network} — retrying on the next drain pass",
		format_native_units(quoted_wei, 9),
		format_native_units(ceiling_wei, 9)
	)))
}

/// A read-path RPC failure (nonce/gas) is always retryable — nothing was sent.
fn read_err(err: RpcError) -> CustodyError {
	CustodyError::Unavailable(err.to_string())
}

fn db_unavailable(err: sqlx::Error) -> CustodyError {
	CustodyError::Unavailable(format!("custody db: {err}"))
}

/// Node responses that mean the transaction is already submitted (idempotent re-send).
fn already_accepted(msg: &str) -> bool {
	let m = msg.to_lowercase();
	m.contains("already known") || m.contains("known transaction") || m.contains("already imported") || m.contains("already exists")
}

#[cfg(test)]
mod tests {
	use domain::money::{Network, Usdt};

	use super::{WEI_PER_GWEI, already_accepted, gas_price_within_ceiling, onchain_transfer_amount, split_evm_tx_ref};
	use crate::ports::custody::CustodyError;

	/// The reference is operator-typed, so this parse is the outer edge of the verification.
	/// Everything it lets through is looked up on-chain; everything malformed must be refused
	/// here rather than turning into a lookup for some other transaction.
	#[test]
	fn only_a_well_formed_reference_reaches_the_chain() {
		let hash = "0xfeed5b7c90b4644097c81d79c3bd0abdf2a53fc25c694e3f7316beb43d412bf5";
		assert_eq!(split_evm_tx_ref(&format!("{hash}:745")), Some((hash.to_owned(), 745)));
		// Case folds to the form the watcher mints, so both spellings share one idempotency key.
		assert_eq!(split_evm_tx_ref(&format!("{}:0", hash.to_uppercase().replace("0X", "0x"))), Some((hash.to_owned(), 0)));
		// A hash of the wrong length, or with non-hex in it, is not a transaction we can look up.
		assert_eq!(split_evm_tx_ref("0xdeadbeef:1"), None);
		assert_eq!(split_evm_tx_ref(&format!("{}g:1", &hash[..65])), None);
		// No log index, a non-numeric one, or a bare hash: nothing to identify the transfer.
		assert_eq!(split_evm_tx_ref(hash), None);
		assert_eq!(split_evm_tx_ref(&format!("{hash}:")), None);
		assert_eq!(split_evm_tx_ref(&format!("{hash}:one")), None);
		// A negative index would silently parse as an error, not wrap to a real log.
		assert_eq!(split_evm_tx_ref(&format!("{hash}:-1")), None);
	}

	#[test]
	fn recognises_already_submitted_responses() {
		assert!(already_accepted("already known"));
		assert!(already_accepted("ALREADY KNOWN"));
		assert!(already_accepted("known transaction: 0xabc"));
		assert!(already_accepted("transaction already imported"));
		assert!(!already_accepted("insufficient funds for gas * price + value"));
		assert!(!already_accepted("nonce too low"));
	}

	/// A gas-price spike is a market condition the relay must retry, never a policy refusal
	/// that parks: only a quote strictly above the ceiling trips the pre-check, and it trips
	/// as `Unavailable` (retry from the same `seq`), not `Rejected` (park until unparked).
	#[test]
	fn a_gas_price_spike_is_transient_not_a_refusal() {
		let ceiling = 5_000 * WEI_PER_GWEI;
		assert!(gas_price_within_ceiling(Network::Polygon, ceiling, ceiling).is_ok());
		assert!(gas_price_within_ceiling(Network::Polygon, 0, ceiling).is_ok());
		match gas_price_within_ceiling(Network::Polygon, ceiling + 1, ceiling) {
			Err(CustodyError::Unavailable(detail)) => {
				assert!(detail.contains("5000.000000001 gwei"), "quote: {detail}");
				assert!(detail.contains("ceiling 5000 gwei"), "ceiling: {detail}");
				assert!(detail.contains("on polygon"), "rail: {detail}");
			}
			other => panic!("a spike must be Unavailable, got {other:?}"),
		}
	}

	#[test]
	fn signs_the_transfer_at_the_rail_on_chain_precision() {
		// 50 USDT canonical (50e18 18-dp base units).
		let fifty = Usdt::from_base_units(50_000_000_000_000_000_000);
		// BEP20 USDT is 18-dp: the raw transfer value equals the canonical base units 1:1.
		assert_eq!(onchain_transfer_amount(Network::Bep20, fifty).unwrap(), 50_000_000_000_000_000_000);
		// Polygon USDT is 6-dp: the raw transfer value MUST be scaled down by 10^12 — the bug this
		// guards is signing `base_units()` (50e18) against a 6-dp token, which would send 10^12× too much.
		assert_eq!(onchain_transfer_amount(Network::Polygon, fifty).unwrap(), 50_000_000);
		// Sub-precision dust (1 canonical base unit) is not representable on a 6-dp rail → rejected.
		assert!(onchain_transfer_amount(Network::Polygon, Usdt::from_base_units(1)).is_err());
		assert!(onchain_transfer_amount(Network::Bep20, Usdt::from_base_units(1)).is_ok());
	}
}
