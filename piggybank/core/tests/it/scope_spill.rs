//! SPILL against real Postgres and TigerBeetle: a draw the client marks as the person's own
//! takes the compartment's shortfall from `main` in the same chain, only under a mandate listing
//! SPILL; a released hold gives back what of its spill no capture took; `GetUserBalance` answers
//! what a draw is checked against, and only a mandated client; `PublishUnit` only the unit's
//! client.
//!
//! Each test works in scopes, clients and users of its own.

use domain::{
	balance::{LedgerAccountKey, TransferCode},
	error::DomainError,
	money::{Network, Usdt},
	scope_ledger::{ClientId, Grant, Grants, LedgerRefusal, MandateOperation, SubjectRef},
	scope_operations::{PayoutReason, RequestedLine},
	scopes::{ScopeId, ScopeUnit},
	users::UserId,
};
use piggybank_core::{
	application::{
		scope_charges::{self as charges_app, ChargeRequest},
		scope_ledger::{self as ledger_app, CaptureRequest, ReserveRequest, TransferError, VoidRequest},
		scope_mandates::{self as mandates_app, GrantRequest},
		scope_operations::{self as operations_app, OperationPorts, PayoutRequest},
	},
	infrastructure::operation_feed::PgOperationFeed,
	ports::{
		compartments::CompartmentStore,
		ledger::LedgerTransfer,
		operations::{Operation, OperationFeed},
		scope_ledger::CaptureTarget,
	},
};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::common::{
	self,
	scope_harness::{self, Harness, key, label, mandate_ports, ports, usdt},
};

fn subject_ref() -> SubjectRef {
	SubjectRef::parse(&format!("action:{}", Uuid::new_v4())).unwrap()
}

async fn harness() -> Option<Harness> {
	scope_harness::harness("scope spill tests").await
}

async fn own_scope(h: &Harness) -> ScopeId {
	scope_harness::own_scope(h, "s", "Spill scope").await
}

async fn deposit(h: &Harness, to: LedgerAccountKey, amount: &str) {
	h.ledger
		.post(&LedgerTransfer {
			id: Uuid::new_v4().as_u128(),
			debit: LedgerAccountKey::CryptoWallet(Network::Bep20),
			credit: to,
			amount: usdt(amount).base_units(),
			code: TransferCode::Deposit,
			reference: 0,
		})
		.await
		.unwrap();
}

/// The conductor's shape: a client granted the scope's compartments and its unit, owning
/// `conductor:spent`, and a user with `main` and `allocated` in it, who granted `operations`.
struct World {
	client: ClientId,
	scope: ScopeId,
	grants: Grants,
	user: UserId,
	subject: String,
}

async fn world(h: &Harness, main: &str, allocated: &str, operations: Vec<MandateOperation>) -> World {
	let client = ClientId::parse(&format!("c-{}", &Uuid::new_v4().simple().to_string()[..12])).unwrap();
	let scope = own_scope(h).await;
	let grants = Grants::new(vec![Grant {
		client: client.clone(),
		scope: scope.clone(),
		label_prefix: "conductor:".into(),
		compartments: true,
		unit: true,
	}])
	.unwrap();
	ledger_app::open_account(&ports(h, &grants), &client, &scope, &label("conductor:spent"), &key()).await.unwrap();
	let user = UserId::new();
	let subject = format!("itest-{}", Uuid::new_v4());
	sqlx::query("INSERT INTO users (id, auth_subject, email) VALUES ($1, $2, $3)")
		.bind(user.raw())
		.bind(&subject)
		.bind(format!("{}@example.com", Uuid::new_v4().simple()))
		.execute(&h.pool)
		.await
		.unwrap();
	deposit(h, LedgerAccountKey::UserClaim(user), main).await;
	deposit(h, LedgerAccountKey::ScopeClaim(user, scope.clone()), allocated).await;
	let mandate_ports = mandate_ports(h, &grants);
	let grant = GrantRequest {
		scope: scope.clone(),
		client: client.clone(),
		cap_per_op: usdt("100"),
		cap_24h: usdt("150"),
		cap_outstanding: None,
		cap_book_fill_24h: None,
		operations,
		expires_at: None,
		idempotency_key: key(),
	};
	mandates_app::grant(&mandate_ports, user, grant).await.unwrap();
	World {
		client,
		scope,
		grants,
		user,
		subject,
	}
}

fn charge(w: &World, amount: &str, started_by_person: bool) -> ChargeRequest {
	ChargeRequest {
		scope: w.scope.clone(),
		auth_subject: w.subject.clone(),
		amount: usdt(amount),
		to: label("conductor:spent"),
		memo: "Lead".into(),
		subject_ref: subject_ref(),
		idempotency_key: key(),
		started_by_person,
	}
}

fn reserve(w: &World, amount: &str, started_by_person: bool) -> ReserveRequest {
	ReserveRequest {
		scope: w.scope.clone(),
		auth_subject: w.subject.clone(),
		amount: usdt(amount),
		ttl_seconds: 0,
		subject_ref: subject_ref(),
		idempotency_key: key(),
		started_by_person,
	}
}

async fn posted(h: &Harness, key: LedgerAccountKey) -> Usdt {
	Usdt::from_base_units(h.ledger.balance(&key).await.unwrap().posted)
}

fn refusal<T: std::fmt::Debug>(result: Result<T, TransferError>) -> LedgerRefusal {
	match result {
		Err(TransferError::Refused(refusal)) => refusal,
		other => panic!("expected a refusal, got {other:?}"),
	}
}

#[tokio::test]
async fn a_person_started_charge_takes_only_the_shortfall_from_main() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "100", "30", vec![MandateOperation::Charge, MandateOperation::Spill]).await;
	let p = ports(&h, &w.grants);

	let charged = charges_app::charge(&p, &w.client, charge(&w, "50", true)).await.unwrap();
	assert_eq!(charged.charge.terms().spilled, usdt("20"));

	// Recorded, not yet posted: both sides already count it.
	let balance = ledger_app::get_user_balance(&p, &w.client, &w.scope, &w.subject).await.unwrap();
	assert_eq!((balance.available, balance.main_available), (Usdt::ZERO, Some(usdt("80"))));
	assert_eq!(balance.mandate.usage.drawn_24h, usdt("50"));

	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, LedgerAccountKey::UserClaim(w.user)).await, usdt("80"));
	assert_eq!(posted(&h, LedgerAccountKey::ScopeClaim(w.user, w.scope.clone())).await, Usdt::ZERO);
	assert_eq!(posted(&h, LedgerAccountKey::ScopeAccount(w.scope.clone(), label("conductor:spent"))).await, usdt("50"));

	// The user's activity: the charge above the spill that funded it.
	let feed = PgOperationFeed::new(h.pool.clone()).list_by_user(w.user, 50).await.unwrap();
	let kinds: Vec<&str> = feed.operations.iter().map(Operation::kind).collect();
	assert_eq!(kinds, ["charge", "spill"]);
}

/// A spill is money into the scope: at every level it is admitted exactly where the user's own
/// move in is.
#[tokio::test]
async fn a_spill_is_admitted_exactly_where_a_move_in_is() {
	let Some(h) = harness().await else { return };
	for floor in [0, 1, 2] {
		let w = world(&h, "100", "0", vec![MandateOperation::Charge, MandateOperation::Spill]).await;
		sqlx::query("UPDATE scope_policies SET min_kyc_level = $2 WHERE scope = $1")
			.bind(w.scope.as_str())
			.bind(floor)
			.execute(&h.pool)
			.await
			.unwrap();
		let policy = h.scopes.scope(&w.scope).await.unwrap().unwrap().policy;
		for level in [0, 1, 2] {
			common::set_kyc_level(&h.pool, w.user, level).await;
			let spilled = charges_app::charge(&ports(&h, &w.grants), &w.client, charge(&w, "1", true)).await;
			assert_eq!(spilled.is_ok(), policy.admits_move_in(level as u32), "floor {floor}, level {level}: {spilled:?}");
		}
	}
	// A charge left queued would post in the middle of a sibling's platform-wide sums.
	common::drain_to_quiescence(&h.relay, &h.pool).await;
}

#[tokio::test]
async fn a_shortfall_without_the_mark_or_spill_is_insufficient_funds() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "100", "30", vec![MandateOperation::Charge, MandateOperation::Spill]).await;
	let p = ports(&h, &w.grants);
	assert_eq!(refusal(charges_app::charge(&p, &w.client, charge(&w, "50", false)).await), LedgerRefusal::InsufficientFunds);
	assert_eq!(refusal(charges_app::charge(&p, &w.client, charge(&w, "101", true)).await), LedgerRefusal::MandateCap);

	let w = world(&h, "10", "30", vec![MandateOperation::Charge, MandateOperation::Spill]).await;
	let p = ports(&h, &w.grants);
	assert_eq!(
		refusal(charges_app::charge(&p, &w.client, charge(&w, "50", true)).await),
		LedgerRefusal::InsufficientFunds,
		"more than main can cover"
	);

	let w = world(&h, "100", "30", vec![MandateOperation::Charge]).await;
	let p = ports(&h, &w.grants);
	assert_eq!(refusal(charges_app::charge(&p, &w.client, charge(&w, "50", true)).await), LedgerRefusal::InsufficientFunds);
	let balance = ledger_app::get_user_balance(&p, &w.client, &w.scope, &w.subject).await.unwrap();
	assert_eq!(balance.main_available, None, "main is the client's to see only under SPILL");
}

#[tokio::test]
async fn a_released_hold_gives_back_what_of_its_spill_no_capture_took() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "100", "30", vec![MandateOperation::Reserve, MandateOperation::Spill]).await;
	let p = ports(&h, &w.grants);

	let hold = ledger_app::reserve(&p, &w.client, reserve(&w, "50", true)).await.unwrap();
	assert_eq!(hold.hold.terms().spilled, usdt("20"));
	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, LedgerAccountKey::UserClaim(w.user)).await, usdt("80"));

	let capture = CaptureRequest {
		scope: w.scope.clone(),
		hold_id: hold.hold.id().raw(),
		to: CaptureTarget::Account(label("conductor:spent")),
		amount: Some(usdt("20")),
		subject_ref: subject_ref(),
		idempotency_key: key(),
	};
	ledger_app::capture(&p, &w.client, capture).await.unwrap();
	let void = VoidRequest {
		scope: w.scope.clone(),
		hold_id: hold.hold.id().raw(),
		subject_ref: subject_ref(),
		idempotency_key: key(),
	};
	ledger_app::void(&p, &w.client, void).await.unwrap();
	common::drain_to_quiescence(&h.relay, &h.pool).await;

	// The capture took the allocation's own money first: all 20 spilled go back.
	assert_eq!(posted(&h, LedgerAccountKey::UserClaim(w.user)).await, usdt("100"));
	let compartment = h.ledger.balance(&LedgerAccountKey::ScopeClaim(w.user, w.scope.clone())).await.unwrap();
	assert_eq!((Usdt::from_base_units(compartment.posted), compartment.locked), (usdt("10"), 0));
	assert_eq!(posted(&h, LedgerAccountKey::ScopeAccount(w.scope.clone(), label("conductor:spent"))).await, usdt("20"));

	let feed = PgOperationFeed::new(h.pool.clone()).list_by_user(w.user, 50).await.unwrap();
	let rows: Vec<(&str, Usdt)> = feed
		.operations
		.iter()
		.map(|operation| {
			let amount = match operation {
				Operation::Spill { amount, .. } | Operation::Capture { amount, .. } => *amount,
				other => panic!("only the hold's rows: {}", other.kind()),
			};
			(operation.kind(), amount)
		})
		.collect();
	assert_eq!(rows.len(), 3, "{rows:?}");
	for row in [("spill", usdt("20")), ("capture", usdt("20")), ("spill_return", usdt("20"))] {
		assert!(rows.contains(&row), "{row:?} in {rows:?}");
	}
}

#[tokio::test]
async fn a_user_balance_is_for_a_mandated_client_only() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "100", "30", vec![MandateOperation::Charge]).await;
	let p = ports(&h, &w.grants);
	assert_eq!(
		refusal(ledger_app::get_user_balance(&p, &w.client, &w.scope, "nobody-banking-knows").await),
		LedgerRefusal::MandateRequired
	);

	let other = world(&h, "0", "0", vec![MandateOperation::Charge]).await;
	let both = Grants::new(vec![
		w.grants.in_scope(&w.client, &w.scope).next().unwrap().clone(),
		Grant {
			client: other.client.clone(),
			scope: w.scope.clone(),
			label_prefix: "other:".into(),
			compartments: true,
			unit: false,
		},
	])
	.unwrap();
	assert_eq!(
		refusal(ledger_app::get_user_balance(&ports(&h, &both), &other.client, &w.scope, &w.subject).await),
		LedgerRefusal::MandateRequired,
		"the user granted this client nothing"
	);

	let balance = ledger_app::get_user_balance(&p, &w.client, &w.scope, &w.subject).await.unwrap();
	assert_eq!((balance.available, balance.held), (usdt("30"), Usdt::ZERO));
	assert_eq!(balance.mandate.mandate.terms.caps.per_24h, usdt("150"));
}

#[tokio::test]
async fn only_the_units_client_publishes_it() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "0", "0", vec![MandateOperation::Charge]).await;
	let unit = ScopeUnit::new("SA Tokens".into(), "SAT".into(), 10_000).unwrap();

	let other = ClientId::parse(&format!("c-{}", &Uuid::new_v4().simple().to_string()[..12])).unwrap();
	let grants = Grants::new(vec![
		w.grants.in_scope(&w.client, &w.scope).next().unwrap().clone(),
		Grant {
			client: other.clone(),
			scope: w.scope.clone(),
			label_prefix: "other:".into(),
			compartments: true,
			unit: false,
		},
	])
	.unwrap();
	let p = ports(&h, &grants);
	assert_eq!(refusal(ledger_app::publish_unit(&p, &other, &w.scope, &unit).await), LedgerRefusal::NotGranted);
	assert!(h.scopes.scope(&w.scope).await.unwrap().unwrap().unit.is_none());

	ledger_app::publish_unit(&p, &w.client, &w.scope, &unit).await.unwrap();
	let cheaper = ScopeUnit::new("SA Tokens".into(), "SAT".into(), 5_000).unwrap();
	ledger_app::publish_unit(&p, &w.client, &w.scope, &cheaper).await.unwrap();
	assert_eq!(h.scopes.scope(&w.scope).await.unwrap().unwrap().unit, Some(cheaper), "the current rate replaces the last");
}

#[tokio::test]
async fn a_refund_of_a_spilled_charge_gives_main_back_first() {
	let Some(h) = harness().await else { return };
	let w = world(&h, "100", "30", vec![MandateOperation::Charge, MandateOperation::Spill]).await;
	let p = ports(&h, &w.grants);
	let charged = charges_app::charge(&p, &w.client, charge(&w, "50", true)).await.unwrap();
	assert_eq!(charged.charge.terms().spilled, usdt("20"));
	common::drain_to_quiescence(&h.relay, &h.pool).await;

	let executor = Notify::new();
	let ops = OperationPorts {
		base: &p,
		payouts: &h.store,
		operations: &h.store,
		executor: &executor,
	};
	let refund = |amount: &str, refund_of: Option<Uuid>| PayoutRequest {
		scope: w.scope.clone(),
		from: label("conductor:spent"),
		lines: vec![RequestedLine {
			auth_subject: w.subject.clone(),
			amount: usdt(amount),
		}],
		reason: PayoutReason::Refund,
		subject_ref: subject_ref(),
		memo: "Lead not delivered".into(),
		idempotency_key: key(),
		refund_of,
	};
	let charge_id = Some(charged.charge.id().raw());
	// Room beyond the charge, so the cap and not the account's balance refuses the last refund.
	deposit(&h, LedgerAccountKey::ScopeAccount(w.scope.clone(), label("conductor:spent")), "10").await;
	let invalid = |result: Result<_, TransferError>| matches!(result, Err(TransferError::Domain(DomainError::Validation(_))));
	assert!(invalid(operations_app::payout(&ops, &w.client, refund("1", None)).await), "a refund names its charge");
	assert!(matches!(
		operations_app::payout(&ops, &w.client, refund("1", Some(Uuid::new_v4()))).await,
		Err(TransferError::Domain(DomainError::NotFound { entity: "charge", .. }))
	));

	// The spill goes back first: all of 15, then the 5 left of it out of 30.
	let first = operations_app::payout(&ops, &w.client, refund("15", charge_id)).await.unwrap();
	assert_eq!(first.payout.terms().refund.map(|refund| refund.to_main), Some(usdt("15")));
	let second = operations_app::payout(&ops, &w.client, refund("30", charge_id)).await.unwrap();
	assert_eq!(second.payout.terms().refund.map(|refund| refund.to_main), Some(usdt("5")));
	assert!(
		invalid(operations_app::payout(&ops, &w.client, refund("5.000000000000000001", charge_id)).await),
		"past the charge"
	);

	common::drain_to_quiescence(&h.relay, &h.pool).await;
	assert_eq!(posted(&h, LedgerAccountKey::UserClaim(w.user)).await, usdt("100"));
	assert_eq!(posted(&h, LedgerAccountKey::ScopeClaim(w.user, w.scope.clone())).await, usdt("25"));
	assert_eq!(posted(&h, LedgerAccountKey::ScopeAccount(w.scope.clone(), label("conductor:spent"))).await, usdt("15"));

	let feed = PgOperationFeed::new(h.pool.clone()).list_by_user(w.user, 50).await.unwrap();
	let mut kinds: Vec<&str> = feed.operations.iter().map(Operation::kind).collect();
	kinds.sort_unstable();
	assert_eq!(kinds, ["charge", "refund", "refund", "spill", "spill_return", "spill_return"]);
}
