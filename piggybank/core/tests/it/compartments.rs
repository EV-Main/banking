//! Users' compartments by scope — real Postgres and TigerBeetle. Every query of the
//! compartment store runs here at least once: listing the registry with its policies, the
//! idempotent move record, the rolling 24 h sum, and the relay posting a move.
//!
//! Scopes a test changes (state, policy) are its own, created under a fresh id, so tests
//! sharing this binary's database never see each other's switches. The seeded `invest` and
//! `sa` rows are only read.

use std::sync::Arc;

use domain::{
	auth::AuthSubject,
	balance::{LedgerAccountKey, TransferCode},
	error::DomainError,
	money::{Network, TxRef, Usdt},
	scopes::{Compartment, MoveDenied, MoveRefusal, MoveState, ScopeId, ScopeState},
	users::{Email, UserId},
};
use piggybank_core::{
	application::{
		balance as balance_app,
		compartments::{self as compartments_app, CompartmentPorts, MoveError},
		wallet as wallet_app, withdrawals as withdrawal_app,
	},
	infrastructure::{
		compartments::PgCompartments, custody::StubCustody, deposits::PgDeposits, outflow::PgOutflowPolicy, reaper::Reaper, relay::Relay, users::PgUsers, withdrawals::PgWithdrawals,
	},
	ports::{
		UserRepository,
		compartments::{CompartmentStore, InFlight, MoveAdmission},
		ledger::{Ledger, LedgerTransfer, LockedReads},
	},
};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::common;

struct Harness {
	pool: PgPool,
	ledger: Arc<dyn Ledger>,
	store: PgCompartments,
	outflow: PgOutflowPolicy,
	users: PgUsers,
	deposits: PgDeposits,
	relay: Relay,
	notify: Arc<Notify>,
	_serial: tokio::sync::MutexGuard<'static, ()>,
}

async fn harness() -> Option<Harness> {
	let serial = common::outbox_serial().await;
	let pool = common::pool().await?;
	let ledger = common::seeded_ledger(&pool, "compartment tests").await?;
	let notify = Arc::new(Notify::new());
	Some(Harness {
		store: PgCompartments::new(pool.clone()),
		outflow: PgOutflowPolicy::new(pool.clone()),
		users: PgUsers::new(pool.clone()),
		deposits: PgDeposits::new(pool.clone()),
		relay: Relay::new(pool.clone(), ledger.clone(), Arc::new(piggybank_core::infrastructure::custody::StubCustody), notify.clone()),
		pool,
		ledger,
		notify,
		_serial: serial,
	})
}

fn ports(h: &Harness) -> CompartmentPorts<'_> {
	CompartmentPorts {
		store: &h.store,
		ledger: h.ledger.as_ref(),
		policy: &h.outflow,
		relay: &h.notify,
	}
}

fn usdt(raw: &str) -> Usdt {
	Usdt::parse_decimal(raw).unwrap()
}

fn side(raw: &str) -> Compartment {
	Compartment::parse(raw).unwrap()
}

fn key() -> String {
	Uuid::new_v4().to_string()
}

/// A verified user holding `funds` in `main`, landed on the ledger.
async fn funded_user(h: &Harness, funds: &str) -> UserId {
	let subject = AuthSubject::parse(&format!("itest-{}", Uuid::new_v4())).unwrap();
	let email = Email::parse(&format!("u{}@example.com", Uuid::new_v4().simple())).unwrap();
	let user = h.users.provision(subject, email, true).await.unwrap().id();
	common::set_kyc_level(&h.pool, user, 1).await;
	let tx_ref = TxRef::parse(&format!("itest-{}", Uuid::new_v4())).unwrap();
	balance_app::record_deposit(&h.deposits, &h.notify, tx_ref, user, Network::Bep20, usdt(funds)).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	user
}

/// A scope of this test's own, active, with the default policy.
async fn own_scope(h: &Harness) -> ScopeId {
	let id = ScopeId::parse(&format!("t_{}", &Uuid::new_v4().simple().to_string()[..12])).unwrap();
	sqlx::query("INSERT INTO scopes (id, display_name) VALUES ($1, 'Test scope')")
		.bind(id.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
	sqlx::query("INSERT INTO scope_policies (scope) VALUES ($1)").bind(id.as_str()).execute(&h.pool).await.unwrap();
	id
}

/// Set one of the policy's TEXT amount columns.
async fn set_policy(h: &Harness, scope: &ScopeId, column: &str, value: &str) {
	// `column` is one of this file's literals, never input.
	let sql = format!("UPDATE scope_policies SET {column} = $2, updated_at = now() WHERE scope = $1");
	sqlx::query(sqlx::AssertSqlSafe(sql)).bind(scope.as_str()).bind(value).execute(&h.pool).await.unwrap();
}

async fn set_state(h: &Harness, scope: &ScopeId, state: ScopeState) {
	sqlx::query("UPDATE scopes SET state = $2 WHERE id = $1")
		.bind(scope.as_str())
		.bind(state.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
}

async fn posted(h: &Harness, key: &LedgerAccountKey) -> Usdt {
	Usdt::from_base_units(h.ledger.balance(key).await.unwrap().posted)
}

async fn move_funds(h: &Harness, user: UserId, from: &str, to: &str, amount: &str, idempotency_key: &str) -> Result<piggybank_core::ports::compartments::RecordedMove, MoveError> {
	compartments_app::move_funds(&ports(h), user, side(from), side(to), usdt(amount), idempotency_key).await
}

fn refusal(result: Result<piggybank_core::ports::compartments::RecordedMove, MoveError>) -> MoveRefusal {
	match result {
		Err(MoveError::Refused(denied)) => denied.reason,
		other => panic!("expected a refusal, got {other:?}"),
	}
}

#[tokio::test]
async fn the_seeded_scopes_list_after_main_with_their_policy() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "5").await;
	let (views, kyc_level) = compartments_app::list_compartments(&ports(&h), user).await.unwrap();
	assert_eq!(kyc_level, 1);
	assert_eq!(views[0].compartment, Compartment::Main, "main comes first");
	assert_eq!(views[0].total, usdt("5"));
	assert!(views[0].scope.is_none(), "main has no policy");
	for seeded in ["invest", "sa"] {
		let view = views.iter().find(|v| v.compartment.as_str() == seeded).unwrap_or_else(|| panic!("{seeded} is not listed"));
		assert_eq!(view.total, Usdt::ZERO, "never entered reads zero");
		let scope = view.scope.as_ref().unwrap();
		assert_eq!(scope.state, ScopeState::Active);
		// Migration 0061 (banking#523): level 1, 1000 per move, 5000 per rolling 24 h.
		assert_eq!(scope.policy.min_kyc_level, 1);
		assert_eq!((scope.policy.max_per_move, scope.policy.max_moved_in_24h), (Some(usdt("1000")), Some(usdt("5000"))));
		assert_eq!(scope.policy.max_balance, None);
		assert_eq!(
			(scope.policy.auto_payout_per_op, scope.policy.auto_payout_24h, scope.policy.auto_transfer_24h),
			(usdt("1000"), usdt("5000"), usdt("5000"))
		);
	}
	let treasury: Option<String> = sqlx::query_scalar("SELECT owner_client FROM scope_accounts WHERE scope = 'main' AND label = 'treasury'")
		.fetch_optional(&h.pool)
		.await
		.unwrap();
	assert_eq!(treasury.as_deref(), Some("banking"), "the treasury is banking's own account");
}

/// Replaying migration 0061 over a policy an operator has changed must leave it alone.
#[tokio::test]
async fn the_seed_migration_never_overwrites_an_operators_policy() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	sqlx::query("UPDATE scope_policies SET min_kyc_level = 3 WHERE scope = $1")
		.bind(scope.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
	// The migration names `invest` and `sa` only; point its guarded UPDATE at this scope.
	let sql = include_str!("../../migrations/0061_scope_policy_invest_sa.sql").replace("('invest', 'sa')", &format!("('{}')", scope.as_str()));
	sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace("SET LOCAL lock_timeout = '3s';", "")))
		.execute(&h.pool)
		.await
		.unwrap();
	let level: i32 = sqlx::query_scalar("SELECT min_kyc_level FROM scope_policies WHERE scope = $1")
		.bind(scope.as_str())
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(level, 3, "a set policy survives");
	sqlx::query("UPDATE scope_policies SET min_kyc_level = 0 WHERE scope = $1")
		.bind(scope.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
	sqlx::raw_sql(sqlx::AssertSqlSafe(sql.replace("SET LOCAL lock_timeout = '3s';", "")))
		.execute(&h.pool)
		.await
		.unwrap();
	let level: i32 = sqlx::query_scalar("SELECT min_kyc_level FROM scope_policies WHERE scope = $1")
		.bind(scope.as_str())
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(level, 1, "a row still at the 0052 defaults is set");
}

#[tokio::test]
async fn one_compartment_reads_alone_and_an_unknown_scope_is_not_found() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "100").await;
	move_funds(&h, user, "main", "sa", "30", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;

	let (sa, _) = compartments_app::get_compartment(&ports(&h), user, &side("sa")).await.unwrap();
	assert_eq!((sa.compartment.as_str(), sa.total), ("sa", usdt("30")));
	let (main, _) = compartments_app::get_compartment(&ports(&h), user, &Compartment::Main).await.unwrap();
	assert_eq!(main.total, usdt("70"), "main is its own balance, not the sum over compartments");
	let unknown = compartments_app::get_compartment(&ports(&h), user, &side("nowhere")).await;
	assert!(matches!(unknown, Err(DomainError::NotFound { .. })), "got {unknown:?}");
}

#[tokio::test]
async fn money_moves_into_a_compartment_and_back_on_the_ledger() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "100").await;
	let main = LedgerAccountKey::UserClaim(user);
	let sa = LedgerAccountKey::ScopeClaim(user, ScopeId::parse("sa").unwrap());

	let moved = move_funds(&h, user, "main", "sa", "30", &key()).await.unwrap();
	assert_eq!(moved.movement.amount(), usdt("30"));
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!((posted(&h, &main).await, posted(&h, &sa).await), (usdt("70"), usdt("30")));

	move_funds(&h, user, "sa", "main", "12.5", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!((posted(&h, &main).await, posted(&h, &sa).await), (usdt("82.5"), usdt("17.5")));

	let (views, _) = compartments_app::list_compartments(&ports(&h), user).await.unwrap();
	let listed = views.iter().find(|v| v.compartment.as_str() == "sa").unwrap();
	assert_eq!((listed.available, listed.held, listed.total), (usdt("17.5"), Usdt::ZERO, usdt("17.5")));

	// A move is net-zero on the cash invariant and its money is a named part of the claims.
	let inv = h.ledger.cash_invariant().await.unwrap();
	assert!(inv.balanced(), "custody != claims: {inv:?}");
	assert!(inv.scope_claims >= usdt("17.5").base_units(), "compartments are counted: {inv:?}");
	assert_eq!(inv.unclassified(), 0, "no compartment reads as an unknown kind: {inv:?}");
}

#[tokio::test]
async fn a_repeated_key_returns_the_original_move_and_a_reused_one_conflicts() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "50").await;
	let k = key();
	let first = move_funds(&h, user, "main", "sa", "10", &k).await.unwrap();
	let again = move_funds(&h, user, "main", "sa", "10", &k).await.unwrap();
	assert_eq!(again.movement.id(), first.movement.id(), "a repeat is the original");
	assert_eq!(again.created_at, first.created_at);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::UserClaim(user)).await, usdt("40"), "moved once");

	let reused = move_funds(&h, user, "main", "sa", "11", &k).await;
	assert!(matches!(reused, Err(MoveError::Domain(DomainError::Conflict(_)))), "{reused:?}");
	// The store answers a taken key with the original too, without recording a second move.
	let mut racing = domain::scopes::CompartmentMove::request(domain::scopes::CompartmentMoveId::new(), user, side("main"), side("sa"), usdt("10")).unwrap();
	match h.store.record_move(&mut racing, &k, &Refuse).await.unwrap() {
		piggybank_core::ports::compartments::MoveOutcome::Existing(original) => assert_eq!(original.movement.id(), first.movement.id()),
		other => panic!("a taken key was recorded again: {other:?}"),
	}
}

#[tokio::test]
async fn a_move_the_source_cannot_cover_is_refused_before_anything_is_recorded() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "5").await;
	assert_eq!(refusal(move_funds(&h, user, "main", "sa", "5.01", &key()).await), MoveRefusal::InsufficientFunds);
	assert_eq!(
		refusal(move_funds(&h, user, "sa", "main", "1", &key()).await),
		MoveRefusal::InsufficientFunds,
		"an empty compartment"
	);
	let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM compartment_moves WHERE user_id = $1")
		.bind(user.raw())
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(recorded, 0);
}

#[tokio::test]
async fn malformed_and_unknown_moves_are_refused() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "5").await;
	let invalid = |r: Result<_, MoveError>| matches!(r, Err(MoveError::Domain(DomainError::Validation(_))));
	assert!(invalid(move_funds(&h, user, "sa", "invest", "1", &key()).await), "never scope to scope");
	assert!(invalid(move_funds(&h, user, "main", "main", "1", &key()).await));
	assert!(invalid(move_funds(&h, user, "main", "sa", "1", "").await), "a key is required");
	assert!(invalid(move_funds(&h, user, "main", "sa", "1", &"k".repeat(129)).await));
	let unknown = move_funds(&h, user, "main", "nowhere", "1", &key()).await;
	assert!(matches!(unknown, Err(MoveError::Domain(DomainError::NotFound { entity: "scope", .. }))), "{unknown:?}");
}

#[tokio::test]
async fn a_frozen_or_closed_scope_takes_nothing_in_but_lets_money_out() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	let user = funded_user(&h, "20").await;
	move_funds(&h, user, "main", scope.as_str(), "10", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;

	set_state(&h, &scope, ScopeState::Frozen).await;
	assert_eq!(refusal(move_funds(&h, user, "main", scope.as_str(), "1", &key()).await), MoveRefusal::ScopeFrozen);
	move_funds(&h, user, scope.as_str(), "main", "4", &key()).await.expect("out of a frozen scope");

	set_state(&h, &scope, ScopeState::Closed).await;
	assert_eq!(refusal(move_funds(&h, user, "main", scope.as_str(), "1", &key()).await), MoveRefusal::ScopeClosed);
	move_funds(&h, user, scope.as_str(), "main", "6", &key()).await.expect("out of a closed scope");
	common::drain_to_quiescence(&h.relay, &h.pool).await;

	// Emptied, the closed scope drops off the list.
	let (views, _) = compartments_app::list_compartments(&ports(&h), user).await.unwrap();
	assert!(views.iter().all(|v| v.compartment.as_str() != scope.as_str()), "an empty closed scope is listed");
}

#[tokio::test]
async fn a_frozen_user_moves_nothing_in_but_takes_their_money_back_to_main() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "20").await;
	move_funds(&h, user, "main", "sa", "5", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	sqlx::query("UPDATE users SET frozen = true WHERE id = $1").bind(user.raw()).execute(&h.pool).await.unwrap();
	assert_eq!(refusal(move_funds(&h, user, "main", "sa", "1", &key()).await), MoveRefusal::UserFrozen);
	// The money never leaves the platform: back to `main` goes on (wallet.proto).
	move_funds(&h, user, "sa", "main", "5", &key()).await.expect("out of a compartment while frozen");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::UserClaim(user)).await, usdt("20"));
}

#[tokio::test]
async fn the_scope_policy_gates_money_in_and_never_money_out() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	let s = scope.as_str();
	let user = funded_user(&h, "1000").await;

	sqlx::query("UPDATE scope_policies SET min_kyc_level = 2 WHERE scope = $1")
		.bind(s)
		.execute(&h.pool)
		.await
		.unwrap();
	assert_eq!(refusal(move_funds(&h, user, "main", s, "1", &key()).await), MoveRefusal::KycLevel);
	let view = compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap();
	assert!(!view.caller_eligible, "level 1 under a floor of 2");
	common::set_kyc_level(&h.pool, user, 2).await;
	assert!(compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap().caller_eligible);

	set_policy(&h, &scope, "max_per_move", &usdt("50").base_units().to_string()).await;
	assert_eq!(refusal(move_funds(&h, user, "main", s, "50.5", &key()).await), MoveRefusal::MaxPerMove);
	move_funds(&h, user, "main", s, "50", &key()).await.unwrap();

	set_policy(&h, &scope, "max_moved_in_24h", &usdt("80").base_units().to_string()).await;
	move_funds(&h, user, "main", s, "30", &key()).await.unwrap();
	// 50 + 30, both still pending in the control plane: the 24 h figure counts them.
	assert_eq!(refusal(move_funds(&h, user, "main", s, "0.01", &key()).await), MoveRefusal::MaxMovedIn24h);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	// Moving out is never limited by policy, and does not reduce the 24 h figure.
	move_funds(&h, user, s, "main", "70", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(refusal(move_funds(&h, user, "main", s, "0.01", &key()).await), MoveRefusal::MaxMovedIn24h);

	sqlx::query("UPDATE scope_policies SET max_moved_in_24h = NULL, max_balance = $2 WHERE scope = $1")
		.bind(s)
		.bind(usdt("25").base_units().to_string())
		.execute(&h.pool)
		.await
		.unwrap();
	// 10 in the compartment now; 15 more reaches the cap, a cent past it does not.
	assert_eq!(refusal(move_funds(&h, user, "main", s, "15.01", &key()).await), MoveRefusal::MaxBalance);
	move_funds(&h, user, "main", s, "15", &key()).await.unwrap();
	// Not on the ledger yet, but promised: the cap counts the pending move in.
	assert_eq!(refusal(move_funds(&h, user, "main", s, "0.01", &key()).await), MoveRefusal::MaxBalance);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, scope.clone())).await, usdt("25"));
}

fn denied(result: Result<piggybank_core::ports::compartments::RecordedMove, MoveError>) -> MoveDenied {
	match result {
		Err(MoveError::Refused(denied)) => denied,
		other => panic!("expected a refusal, got {other:?}"),
	}
}

/// The operator's step from docs/RUNBOOK-scope-policy.md, on a scope of the test's own.
async fn apply_proposed_kyc_limits(h: &Harness, scope: &ScopeId) {
	let sql = include_str!("../../../../docs/scope-kyc-limits.defaults.sql").replace("('invest', 'sa')", &format!("('{}')", scope.as_str()));
	assert!(!sql.contains("'invest'"), "the file must not reach the seeded scopes, which other tests read");
	sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&h.pool).await.unwrap();
}

/// Migration 0077 on its own changes no decision: a scope that asks for no level still takes
/// level 0's money in.
#[tokio::test]
async fn an_empty_limits_table_changes_no_decision() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	let user = funded_user(&h, "10").await;
	common::set_kyc_level(&h.pool, user, 0).await;
	assert!(compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap().caller_eligible);
	move_funds(&h, user, "main", scope.as_str(), "1", &key()).await.expect("the row asks for no level");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

/// What the code could not read, or what would give a level a daily limit under its own
/// per-move limit, never gets into the table.
#[tokio::test]
async fn the_limits_table_refuses_rows_the_reader_could_not_serve() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	let digits = |n: usize| "9".repeat(n);
	for (per_move, per_24h) in [
		("1".to_owned(), digits(31)),
		(digits(31), digits(31)),
		("0".to_owned(), "1".to_owned()),
		("1.5".to_owned(), "2".to_owned()),
		("10".to_owned(), "9".to_owned()),
	] {
		let written = sqlx::query("INSERT INTO scope_kyc_limits (scope, kyc_level, max_per_move, max_moved_in_24h) VALUES ($1, 2, $2, $3)")
			.bind(scope.as_str())
			.bind(&per_move)
			.bind(&per_24h)
			.execute(&h.pool)
			.await;
		assert!(written.is_err(), "{per_move} / {per_24h} was accepted");
	}
	sqlx::query("INSERT INTO scope_kyc_limits (scope, kyc_level, max_per_move, max_moved_in_24h) VALUES ($1, 2, $2, $2)")
		.bind(scope.as_str())
		.bind(digits(30))
		.execute(&h.pool)
		.await
		.expect("the longest amount the table takes");
	let read = h.store.scope(&scope).await.unwrap().unwrap();
	assert_eq!(read.policy.limits_at(2).max_per_move, Some(Usdt::from_base_units(digits(30).parse().unwrap())));
}

#[tokio::test]
async fn the_limits_on_money_in_follow_the_users_kyc_level() {
	let Some(h) = harness().await else { return };
	let scope = own_scope(&h).await;
	let s = scope.as_str();
	set_policy(&h, &scope, "max_per_move", &usdt("1000").base_units().to_string()).await;
	set_policy(&h, &scope, "max_moved_in_24h", &usdt("5000").base_units().to_string()).await;
	let user = funded_user(&h, "60000").await;
	let over = |reason, limit, required_kyc_level| MoveDenied {
		reason,
		limit: Some(usdt(limit)),
		required_kyc_level,
	};

	// With no rows every level keeps today's limits: the migration alone raises nothing.
	common::set_kyc_level(&h.pool, user, 3).await;
	assert_eq!(denied(move_funds(&h, user, "main", s, "1000.01", &key()).await), over(MoveRefusal::MaxPerMove, "1000", None));

	apply_proposed_kyc_limits(&h, &scope).await;
	// A second run changes nothing.
	apply_proposed_kyc_limits(&h, &scope).await;

	sqlx::query("UPDATE scope_policies SET min_kyc_level = 1 WHERE scope = $1")
		.bind(s)
		.execute(&h.pool)
		.await
		.unwrap();
	common::set_kyc_level(&h.pool, user, 0).await;
	assert_eq!(
		denied(move_funds(&h, user, "main", s, "1", &key()).await),
		MoveDenied {
			reason: MoveRefusal::KycLevel,
			limit: None,
			required_kyc_level: Some(1)
		},
		"level 0 under a floor of 1, as `invest` and `sa` have"
	);
	assert!(!compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap().caller_eligible);

	common::set_kyc_level(&h.pool, user, 1).await;
	assert_eq!(denied(move_funds(&h, user, "main", s, "1000.01", &key()).await), over(MoveRefusal::MaxPerMove, "1000", Some(2)));
	let k = key();
	let first = move_funds(&h, user, "main", s, "1000", &k).await.unwrap();

	common::set_kyc_level(&h.pool, user, 2).await;
	move_funds(&h, user, "main", s, "5000", &key()).await.expect("level 2's own limit");
	assert_eq!(denied(move_funds(&h, user, "main", s, "5000.01", &key()).await), over(MoveRefusal::MaxPerMove, "5000", Some(3)));

	// 6000 moved in over the day: past level 1's 24 h limit, inside level 2's. A downgrade
	// binds the next move, and never the answer to a key already used.
	common::set_kyc_level(&h.pool, user, 1).await;
	assert_eq!(denied(move_funds(&h, user, "main", s, "1", &key()).await), over(MoveRefusal::MaxMovedIn24h, "5000", Some(2)));
	let again = move_funds(&h, user, "main", s, "1000", &k).await.unwrap();
	assert_eq!(again.movement.id(), first.movement.id());

	let view = compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap();
	assert_eq!((view.caller_kyc_level, view.caller_eligible), (1, true));
	let table: Vec<_> = view
		.scope
		.policy
		.limits_by_level()
		.map(|(level, limits)| (level, limits.max_per_move.unwrap(), limits.max_moved_in_24h.unwrap()))
		.collect();
	assert_eq!(table, [(1, usdt("1000"), usdt("5000")), (2, usdt("5000"), usdt("25000")), (3, usdt("25000"), usdt("100000"))]);

	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, scope.clone())).await, usdt("6000"), "refusals moved nothing");
}

#[tokio::test]
async fn main_has_no_policy_and_an_unknown_scope_none_either() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "1").await;
	for scope in [ScopeId::main(), ScopeId::parse("nowhere").unwrap()] {
		let err = compartments_app::get_scope_policy(&ports(&h), user, &scope).await.unwrap_err();
		assert!(matches!(err, DomainError::NotFound { entity: "scope", .. }), "{scope}: {err:?}");
	}
}

/// An admission that refuses everything — proves the store answers a taken key before it
/// asks.
struct Refuse;

#[async_trait::async_trait]
impl MoveAdmission for Refuse {
	async fn admit(&self, _: &InFlight, _: &mut dyn LockedReads) -> Result<(), MoveError> {
		Err(MoveRefusal::InsufficientFunds.into())
	}
}

async fn state_of(h: &Harness, id: Uuid) -> (String, Option<String>) {
	sqlx::query_as("SELECT state, failure_reason FROM compartment_moves WHERE id = $1")
		.bind(id)
		.fetch_one(&h.pool)
		.await
		.unwrap()
}

#[tokio::test]
async fn a_move_is_recorded_pending_and_stamped_posted_by_the_relay() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "10").await;
	let moved = move_funds(&h, user, "main", "sa", "4", &key()).await.unwrap();
	assert_eq!(moved.state, MoveState::Pending);
	assert!(moved.created_at > 0);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(state_of(&h, moved.movement.id().raw()).await, ("posted".to_owned(), None));
}

/// Two moves racing for the same money: the second is refused at once, because the first
/// is counted while it is still in flight — no parking, no relay failure.
#[tokio::test]
async fn the_loser_of_two_moves_is_refused_at_once_not_parked() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "100").await;
	move_funds(&h, user, "main", "sa", "60", &key()).await.unwrap();
	assert_eq!(refusal(move_funds(&h, user, "main", "invest", "60", &key()).await), MoveRefusal::InsufficientFunds);
	move_funds(&h, user, "main", "invest", "40", &key())
		.await
		.expect("what is left after the first is still spendable");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::UserClaim(user)).await, Usdt::ZERO);
}

/// The ledger refusing a move — another flow took the money between the check and the
/// relay — fails it for good: nothing moves, nothing parks, and an operator replaying the
/// event later does not carry it out.
#[tokio::test]
async fn a_move_the_ledger_refuses_fails_for_good() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "10").await;
	let moved = move_funds(&h, user, "main", "sa", "10", &key()).await.unwrap();
	// Spend the claim out from under the queued move, straight on the ledger.
	h.ledger
		.post(&LedgerTransfer {
			id: Uuid::new_v4().as_u128(),
			debit: LedgerAccountKey::UserClaim(user),
			credit: LedgerAccountKey::CryptoWallet(Network::Bep20),
			amount: usdt("5").base_units(),
			code: TransferCode::Withdraw,
			reference: 0,
		})
		.await
		.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	let id = moved.movement.id().raw();
	assert_eq!(state_of(&h, id).await, ("failed".to_owned(), Some("insufficient_funds".to_owned())));
	let parked: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE aggregate_id = $1 AND parked_at IS NOT NULL")
		.bind(id)
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(parked, 0, "a refused move is an outcome, not an event for an operator");

	// Top the claim back up and replay the event as an unpark would: still nothing moves.
	balance_app::record_deposit(
		&h.deposits,
		&h.notify,
		TxRef::parse(&format!("itest-{}", Uuid::new_v4())).unwrap(),
		user,
		Network::Bep20,
		usdt("5"),
	)
	.await
	.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	sqlx::query("UPDATE outbox SET dispatched_at = NULL WHERE aggregate_id = $1")
		.bind(id)
		.execute(&h.pool)
		.await
		.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::UserClaim(user)).await, usdt("10"), "the failed move stayed failed");
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, ScopeId::parse("sa").unwrap())).await, Usdt::ZERO);
}

/// A move whose event a relay dispatched without posting (an older build that did not know
/// the kind) is found by the reaper and replayed — once, whatever the number of sweeps.
#[tokio::test]
async fn the_reaper_replays_a_move_whose_event_was_lost() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "10").await;
	let moved = move_funds(&h, user, "main", "sa", "3", &key()).await.unwrap();
	let id = moved.movement.id().raw();
	sqlx::query("UPDATE outbox SET dispatched_at = now() WHERE aggregate_id = $1")
		.bind(id)
		.execute(&h.pool)
		.await
		.unwrap();
	sqlx::query("UPDATE compartment_moves SET updated_at = now() - interval '1 hour' WHERE id = $1")
		.bind(id)
		.execute(&h.pool)
		.await
		.unwrap();
	let reaper = Reaper::new(h.pool.clone(), Arc::new(PgWithdrawals::new(h.pool.clone())), h.notify.clone()).with_move_redrive_after(std::time::Duration::from_secs(60));
	assert!(reaper.sweep().await.unwrap().redriven_compartment_moves >= 1);
	assert_eq!(reaper.sweep().await.unwrap().redriven_compartment_moves, 0, "a replay waits for its own event");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(state_of(&h, id).await.0, "posted");
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, ScopeId::parse("sa").unwrap())).await, usdt("3"));
	// Replaying a posted move again cannot post it twice: the transfer id is the move's.
	sqlx::query("UPDATE compartment_moves SET state = 'pending', updated_at = now() - interval '1 hour' WHERE id = $1")
		.bind(id)
		.execute(&h.pool)
		.await
		.unwrap();
	reaper.sweep().await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, ScopeId::parse("sa").unwrap())).await, usdt("3"), "posted once");
	assert_eq!(state_of(&h, id).await.0, "posted");
}

/// GetWallet and the balance RPCs add the compartments to `main`.
#[tokio::test]
async fn the_wallet_total_counts_the_compartments() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "30").await;
	move_funds(&h, user, "main", "sa", "12", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	let held = compartments_app::holdings(&h.store, h.ledger.as_ref(), user).await.unwrap();
	assert_eq!((held.main.posted, held.compartments.posted), (usdt("18"), usdt("12")));
	let wallet = wallet_app::get_wallet(
		&wallet_app::WalletPorts {
			ledger: h.ledger.as_ref(),
			deposit_addresses: &common::NoAddresses,
			users: &h.users,
			compartments: &h.store,
		},
		&[],
		piggybank_core::config::KycGate::LIFTED,
		user,
	)
	.await
	.unwrap()
	.balance;
	assert_eq!((wallet.available, wallet.in_compartments, wallet.total), (usdt("18"), usdt("12"), usdt("30")));
}

/// One answer to "what may the user still spend from main": a move recorded a moment ago
/// and not yet on the ledger is already spent for a withdrawal too — refused at once, not
/// left to park in the relay.
#[tokio::test]
async fn a_pending_move_is_already_spent_for_a_withdrawal() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "100").await;
	move_funds(&h, user, "main", "sa", "100", &key()).await.unwrap();
	let withdrawals = PgWithdrawals::new(h.pool.clone());
	let refused = withdrawal_app::request_withdrawal(
		&withdrawal_app::WithdrawalPorts {
			withdrawals: &withdrawals,
			ledger: h.ledger.as_ref(),
			custody: &StubCustody,
			relay: &h.notify,
		},
		&withdrawal_app::AdmissionGates {
			policy: &h.outflow,
			configured: &Network::ALL,
			kyc: piggybank_core::config::KycGate::LIFTED,
		},
		domain::withdrawals::WithdrawalId::new(),
		user,
		Network::Bep20,
		domain::money::WalletAddress::parse(Network::Bep20, "0x52908400098527886E0F7030069857D2E4169EE7").unwrap(),
		usdt("100"),
	)
	.await;
	assert!(matches!(refused, Err(DomainError::Validation(_))), "{refused:?}");
	let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM withdrawals WHERE user_id = $1")
		.bind(user.raw())
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(recorded, 0, "refused before anything was recorded");
	assert_eq!(
		Usdt::from_base_units(h.ledger.spendable(&LedgerAccountKey::UserClaim(user)).await.unwrap()),
		Usdt::ZERO,
		"the ledger still shows 100; the move has it"
	);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

/// A move whose event the relay parks is failed with the park's kind, terminally: the money
/// it promised is spendable again, and an operator unparking the event moves nothing.
#[tokio::test]
async fn a_parked_move_is_failed_and_its_unpark_moves_nothing() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "10").await;
	let moved = move_funds(&h, user, "main", "sa", "10", &key()).await.unwrap();
	let id = moved.movement.id().raw();
	// An event the relay cannot plan — the shape of a corrupt or foreign payload.
	sqlx::query("UPDATE outbox SET payload = '{\"type\":\"moved\"}'::jsonb WHERE aggregate_id = $1")
		.bind(id)
		.execute(&h.pool)
		.await
		.unwrap();
	h.relay.drain().await;
	assert_eq!(state_of(&h, id).await, ("failed".to_owned(), Some("parked:unplannable".to_owned())));
	assert_eq!(
		Usdt::from_base_units(h.ledger.spendable(&LedgerAccountKey::UserClaim(user)).await.unwrap()),
		usdt("10"),
		"the promise is released"
	);

	// Unpark the way `BalanceService.UnparkEvent` does, with a payload that would plan now.
	let event = serde_json::json!({"type": "moved", "move_id": id, "user": user.raw(), "from": "main", "to": "sa", "amount": usdt("10").base_units().to_string()});
	sqlx::query("UPDATE outbox SET parked_at = NULL, attempts = 0, payload = $2 WHERE aggregate_id = $1")
		.bind(id)
		.bind(event)
		.execute(&h.pool)
		.await
		.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(state_of(&h, id).await.0, "failed", "terminal");
	assert_eq!(posted(&h, &LedgerAccountKey::UserClaim(user)).await, usdt("10"), "nothing moved");
}

/// Two requests under one key naming different sources: the key is locked before any claim,
/// so the second finds the first and is told the key is taken — never an internal error.
#[tokio::test]
async fn one_key_across_two_sources_records_one_move() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "20").await;
	move_funds(&h, user, "main", "sa", "5", &key()).await.unwrap();
	move_funds(&h, user, "main", "invest", "5", &key()).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	let k = key();
	let (a, b) = tokio::join!(move_funds(&h, user, "sa", "main", "5", &k), move_funds(&h, user, "invest", "main", "5", &k));
	let conflicts = [&a, &b].iter().filter(|r| matches!(r, Err(MoveError::Domain(DomainError::Conflict(_))))).count();
	assert_eq!((a.is_ok() as usize) + (b.is_ok() as usize), 1, "{a:?} {b:?}");
	assert_eq!(conflicts, 1, "{a:?} {b:?}");
	let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM compartment_moves WHERE user_id = $1 AND idempotency_key = $2")
		.bind(user.raw())
		.bind(&k)
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(recorded, 1);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

/// Dust and bursts are refused before they reach the platform's one relay.
#[tokio::test]
async fn a_move_below_the_minimum_or_past_the_rate_is_refused() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "1").await;
	assert_eq!(refusal(move_funds(&h, user, "main", "sa", "0.009", &key()).await), MoveRefusal::AmountBelowMinimum);
	for _ in 0..domain::scopes::MAX_MOVES_PER_MINUTE {
		move_funds(&h, user, "main", "sa", "0.01", &key()).await.expect("within the rate");
	}
	assert_eq!(refusal(move_funds(&h, user, "main", "sa", "0.01", &key()).await), MoveRefusal::RateLimited);
	assert_eq!(
		refusal(move_funds(&h, user, "sa", "main", "0.01", &key()).await),
		MoveRefusal::RateLimited,
		"per user, either direction"
	);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

/// A withdrawal's cover is asked again under the claim's lock: the repository refuses a
/// spend the claim no longer covers, whatever the use case read before it.
#[tokio::test]
async fn the_withdrawal_repository_checks_the_cover_under_its_lock() {
	use piggybank_core::ports::{WithdrawalRepository, ledger::ClaimCovers};
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "10").await;
	move_funds(&h, user, "main", "sa", "8", &key()).await.unwrap();
	let mut withdrawal = domain::withdrawals::Withdrawal::request(
		domain::withdrawals::WithdrawalId::new(),
		domain::withdrawals::WithdrawalSource::User(user),
		Network::Bep20,
		domain::money::WalletAddress::parse(Network::Bep20, "0x52908400098527886E0F7030069857D2E4169EE7").unwrap(),
		usdt("5"),
		usdt("1"),
	)
	.unwrap();
	let guard = ClaimCovers {
		ledger: h.ledger.as_ref(),
		key: LedgerAccountKey::UserClaim(user),
		amount: usdt("5").base_units(),
		refusal: "insufficient available balance to withdraw",
	};
	let refused = PgWithdrawals::new(h.pool.clone()).open(&mut withdrawal, &guard).await;
	assert!(matches!(refused, Err(DomainError::Validation(_))), "{refused:?}");
	let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM withdrawals WHERE user_id = $1")
		.bind(user.raw())
		.fetch_one(&h.pool)
		.await
		.unwrap();
	assert_eq!(recorded, 0);
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

/// Money leaving banking's treasury that no approved payment accounts for is a finding.
#[tokio::test]
async fn an_unapproved_treasury_debit_is_reported() {
	use piggybank_core::infrastructure::reconciliation::Reconciliation;
	let Some(h) = harness().await else { return };
	let reconciliation = Reconciliation::new(h.pool.clone(), h.ledger.clone());
	let before = reconciliation.scan().await.unwrap();
	let treasury = domain::balance::Party::Treasury.claim_key();
	for (debit, credit) in [
		(LedgerAccountKey::CryptoWallet(Network::Bep20), treasury.clone()),
		(treasury, LedgerAccountKey::CryptoWallet(Network::Bep20)),
	] {
		h.ledger
			.post(&LedgerTransfer {
				id: Uuid::new_v4().as_u128(),
				debit,
				credit,
				amount: usdt("3").base_units(),
				code: TransferCode::WithdrawFee,
				reference: 0,
			})
			.await
			.unwrap();
	}
	let after = reconciliation.scan().await.unwrap();
	assert_eq!(after.treasury_debits - before.treasury_debits, usdt("3").base_units());
	assert_eq!(after.treasury_debits_approved, before.treasury_debits_approved, "nobody approved it");
	assert!(!after.clean());
}

/// Polls every future in this one task until all are done — a burst a client fires at once.
async fn all<'a, T>(mut futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>>>) -> Vec<T> {
	let mut done: Vec<Option<T>> = futures.iter().map(|_| None).collect();
	std::future::poll_fn(|cx| {
		let mut waiting = false;
		for (future, slot) in futures.iter_mut().zip(done.iter_mut()) {
			if slot.is_none() {
				match future.as_mut().poll(cx) {
					std::task::Poll::Ready(value) => *slot = Some(value),
					std::task::Poll::Pending => waiting = true,
				}
			}
		}
		if waiting { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
	})
	.await;
	done.into_iter().map(|value| value.expect("polled to completion")).collect()
}

/// More moves of one user at once than the pool has connections (#507): each waits for the
/// user's lock on a connection of its own, so the holder must decide on the connection it
/// already has. Asking the pool for a second one stalled the burst until the pool's acquire
/// timeout and failed it as internal errors. The user's lock is held until the burst has
/// filled the pool with waiters, so the race is the same on every run.
#[tokio::test]
async fn a_burst_of_moves_past_the_pool_size_is_rate_limited_not_stalled() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "100").await;
	let burst = 3 * domain::scopes::MAX_MOVES_PER_MINUTE as usize;
	let mut gate = h.pool.begin().await.unwrap();
	piggybank_core::infrastructure::outbox::lock_named(&mut gate, &format!("compartment_user:{user}")).await.unwrap();
	type Move<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<piggybank_core::ports::compartments::RecordedMove, MoveError>> + 'a>>;
	let keys: Vec<String> = (0..burst).map(|_| key()).collect();
	let moves = keys.iter().map(|k| Box::pin(move_funds(&h, user, "main", "sa", "1", k)) as Move<'_>).collect();
	let open_gate = async {
		// Every other connection of the pool waiting on the user's lock.
		loop {
			let waiting: i64 = sqlx::query_scalar(
				"SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
			)
			.fetch_one(&mut *gate)
			.await
			.unwrap();
			if waiting >= 9 {
				break;
			}
			tokio::time::sleep(std::time::Duration::from_millis(20)).await;
		}
		gate.commit().await.unwrap();
	};
	let (results, ()) = tokio::time::timeout(std::time::Duration::from_secs(20), async { tokio::join!(all(moves), open_gate) })
		.await
		.expect("the burst finished well inside the pool's acquire timeout");
	let recorded = results.iter().filter(|result| result.is_ok()).count();
	let limited = results
		.iter()
		.filter(|result| {
			matches!(
				result,
				Err(MoveError::Refused(MoveDenied {
					reason: MoveRefusal::RateLimited,
					..
				}))
			)
		})
		.count();
	assert_eq!((recorded, limited), (domain::scopes::MAX_MOVES_PER_MINUTE as usize, burst - recorded), "{results:?}");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(user, ScopeId::parse("sa").unwrap())).await, usdt("10"));
}

fn withdrawal_ports<'a>(h: &'a Harness, withdrawals: &'a PgWithdrawals) -> (withdrawal_app::WithdrawalPorts<'a>, withdrawal_app::AdmissionGates<'a>) {
	(
		withdrawal_app::WithdrawalPorts {
			withdrawals,
			ledger: h.ledger.as_ref(),
			custody: &StubCustody,
			relay: &h.notify,
		},
		withdrawal_app::AdmissionGates {
			policy: &h.outflow,
			configured: &Network::ALL,
			kyc: piggybank_core::config::KycGate::LIFTED,
		},
	)
}

async fn withdraw(h: &Harness, user: UserId, amount: &str) -> Result<(), DomainError> {
	let withdrawals = PgWithdrawals::new(h.pool.clone());
	let (ports, gates) = withdrawal_ports(h, &withdrawals);
	withdrawal_app::request_withdrawal(
		&ports,
		&gates,
		domain::withdrawals::WithdrawalId::new(),
		user,
		Network::Bep20,
		domain::money::WalletAddress::parse(Network::Bep20, "0x52908400098527886E0F7030069857D2E4169EE7").unwrap(),
		usdt(amount),
	)
	.await
	.map(drop)
}

/// Read under the claim's lock, a spend counts every other spend recorded and not yet on
/// the ledger — not only moves. With the relay held, the first withdrawal's reserve is
/// still an outbox event: the second, and a move, must be refused, not parked later.
#[tokio::test]
async fn a_withdrawal_the_relay_has_not_reserved_is_already_spent() {
	let Some(h) = harness().await else { return };
	let user = funded_user(&h, "9.91").await;
	withdraw(&h, user, "6").await.expect("the first withdrawal is covered");
	let second = withdraw(&h, user, "6").await;
	assert!(matches!(second, Err(DomainError::Validation(_))), "{second:?}");
	assert_eq!(refusal(move_funds(&h, user, "main", "sa", "6", &key()).await), MoveRefusal::InsufficientFunds);
	move_funds(&h, user, "main", "sa", "3.91", &key()).await.expect("what is left is spendable");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	let main = h.ledger.balance(&LedgerAccountKey::UserClaim(user)).await.unwrap();
	assert_eq!(Usdt::from_base_units(main.locked), usdt("6"), "one reserve, applied");
	assert_eq!(Usdt::from_base_units(main.available()), Usdt::ZERO);
}

#[tokio::test]
async fn a_withdrawal_and_a_move_share_one_cover_in_either_order() {
	let Some(h) = harness().await else { return };
	let first_withdraws = funded_user(&h, "10").await;
	withdraw(&h, first_withdraws, "6").await.unwrap();
	assert_eq!(refusal(move_funds(&h, first_withdraws, "main", "sa", "6", &key()).await), MoveRefusal::InsufficientFunds);
	let first_moves = funded_user(&h, "10").await;
	move_funds(&h, first_moves, "main", "sa", "6", &key()).await.unwrap();
	let refused = withdraw(&h, first_moves, "6").await;
	assert!(matches!(refused, Err(DomainError::Validation(_))), "{refused:?}");
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, &LedgerAccountKey::ScopeClaim(first_withdraws, ScopeId::parse("sa").unwrap())).await, Usdt::ZERO);
	assert_eq!(
		posted(&h, &LedgerAccountKey::ScopeClaim(first_moves, ScopeId::parse("sa").unwrap())).await,
		usdt("6"),
		"only the second user's move"
	);
}
