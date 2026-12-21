//! The operation-feed port — the caller's activity timeline as one time-ordered
//! stream.
//!
//! A **query-side** port (CQRS read model), not a repository: it spans the
//! projections of every money movement of the caller's and owns none. Nothing here writes, so there is no aggregate to hang a
//! [`Repository`](domain::architecture::Repository) marker on — like [`Deposits`](super::Deposits)
//! it is a plain driven port. The write side stays exactly where it was; this reads
//! the projections those aggregates already maintain.
//!
//! [`Operation`] is a sum type, not a bag of optional fields: a deposit genuinely has
//! no destination address, and modelling that as `Option` everywhere would let an
//! impossible row compile. Flattening to the wire's
//! discriminated message is the service layer's job.

use async_trait::async_trait;
use domain::{
	error::DomainError,
	money::{Network, TxRef, Usdt},
	scopes::{Compartment, MoveState, ScopeId},
	users::UserId,
	withdrawals::WithdrawalState,
};
use uuid::Uuid;

/// The largest page [`OperationFeed::list_by_user`] will return, whatever the caller
/// asks for. There is no cursor API: the timeline is a recent-activity surface, and
/// 200 rows is far beyond any account's realistic history at current scale.
pub const MAX_PAGE: u32 = 200;

/// The page size used when a caller does not specify one.
pub const DEFAULT_PAGE: u32 = 100;

#[async_trait]
pub trait OperationFeed: Send + Sync {
	/// The caller's operations, newest first, capped at `limit`. Returns the page
	/// alongside whether more rows exist beyond it.
	async fn list_by_user(&self, user: UserId, limit: u32) -> Result<OperationPage, DomainError>;
}

/// One page of the timeline. `truncated` distinguishes "this is the whole history"
/// from "this is the newest `limit` of it" — the client can say so rather than imply
/// the account has done nothing else.
pub struct OperationPage {
	pub operations: Vec<Operation>,
	pub truncated: bool,
}

/// One event on the caller's timeline; each variant carries exactly the fields its kind has.
pub enum Operation {
	/// A confirmed on-chain credit. Terminal by construction — the row is written only
	/// once the watcher has the required confirmations, so there is no pending state.
	Deposit { tx_ref: TxRef, network: Network, amount: Usdt, created_at: i64 },
	/// An on-chain payout, at whatever point of the reserve → dispatch → settle saga it
	/// has reached. `tx_ref` is `None` until it settles.
	Withdrawal {
		id: Uuid,
		network: Network,
		/// The destination **as recorded**, not a re-parsed [`WalletAddress`]. This row is
		/// displayed, never paid to — the address was validated when the withdrawal was
		/// requested, and re-asserting a chain's address rules at read time only means a
		/// rule that later tightens takes the caller's whole timeline (deposits included)
		/// down with the one row it rejects.
		address: String,
		amount: Usdt,
		fee: Usdt,
		state: WithdrawalState,
		tx_ref: Option<TxRef>,
		created_at: i64,
	},
	/// The caller's own move between `main` and a compartment.
	Move {
		id: Uuid,
		from: Compartment,
		to: Compartment,
		amount: Usdt,
		state: MoveState,
		created_at: i64,
	},
	/// What a draw the caller started took from `main` into its compartment, or (from the
	/// compartment back to `main`) what a released hold or a refund gave back of it.
	Spill {
		id: String,
		from: Compartment,
		to: Compartment,
		amount: Usdt,
		state: MoveState,
		created_at: i64,
	},
	/// A scope's service charging the caller's compartment under their mandate.
	Charge {
		id: Uuid,
		scope: ScopeId,
		amount: Usdt,
		memo: String,
		state: MoveState,
		created_at: i64,
	},
	/// A scope's service taking held money from the caller's compartment.
	Capture { id: String, scope: ScopeId, amount: Usdt, created_at: i64 },
	/// Another user's held money a scope's service filled into the caller's compartment.
	BookFill { id: String, scope: ScopeId, amount: Usdt, created_at: i64 },
	/// A scope paying the caller's compartment: a payout, or (`refund`) a charge given back.
	Payout {
		id: Uuid,
		scope: ScopeId,
		amount: Usdt,
		memo: String,
		refund: bool,
		state: MoveState,
		created_at: i64,
	},
}

impl Operation {
	/// Unix seconds the hub recorded the operation — the sort key the sources are
	/// merged on.
	pub fn created_at(&self) -> i64 {
		match self {
			Self::Deposit { created_at, .. }
			| Self::Withdrawal { created_at, .. }
			| Self::Move { created_at, .. }
			| Self::Spill { created_at, .. }
			| Self::Charge { created_at, .. }
			| Self::Capture { created_at, .. }
			| Self::BookFill { created_at, .. }
			| Self::Payout { created_at, .. } => *created_at,
		}
	}

	/// The wire discriminator.
	pub fn kind(&self) -> &'static str {
		match self {
			Self::Deposit { .. } => "deposit",
			Self::Withdrawal { .. } => "withdrawal",
			Self::Move { .. } => "move",
			Self::Spill { from: Compartment::Main, .. } => "spill",
			Self::Spill { .. } => "spill_return",
			Self::Charge { .. } => "charge",
			Self::Capture { .. } => "capture",
			Self::BookFill { .. } => "book_fill",
			Self::Payout { refund: false, .. } => "payout",
			Self::Payout { refund: true, .. } => "refund",
		}
	}
}
