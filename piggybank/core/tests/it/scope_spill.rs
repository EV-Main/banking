//! SPILL against real Postgres and TigerBeetle: a draw the client marks as the person's own
//! takes the compartment's shortfall from `main` in the same chain, only under a mandate listing
//! SPILL; a released hold gives back what of its spill no capture took; `GetUserBalance` answers
//! what a draw is checked against, and only a mandated client; `PublishUnit` only the unit's
//! client.
//!
//! Each test works in scopes, clients and users of its own.

use std::sync::Arc;

use domain::{
	balance::{LedgerAccountKey, TransferCode},
	money::{Network, Usdt},
	scope_ledger::{ClientId, Grant, Grants, LedgerRefusal, MandateOperation, SubjectRef},
	scopes::{ScopeAccountLabel, ScopeId, ScopeUnit},
	users::UserId,
};
use piggybank_core::{
	application::{
		scope_charges::{self as charges_app, ChargeRequest},
		scope_ledger::{self as ledger_app, CaptureRequest, ReserveRequest, ScopeLedgerPorts, TransferError, VoidRequest},
		scope_mandates::{self as mandates_app, GrantRequest, MandatePorts},
	},
	infrastructure::{compartments::PgCompartments, operation_feed::PgOperationFeed, relay::Relay, scope_ledger::PgScopeLedger},
	ports::{
		compartments::CompartmentStore,
		ledger::{Ledger, LedgerTransfer},
		operations::{Operation, OperationFeed},
		scope_ledger::CaptureTarget,
	},
};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::common;

struct Harness {
	pool: PgPool,
	ledger: Arc<dyn Ledger>,
	store: PgScopeLedger,
	scopes: PgCompartments,
	relay: Relay,
	notify: Arc<Notify>,
	_serial: tokio::sync::MutexGuard<'static, ()>,
}

async fn harness() -> Option<Harness> {
	let serial = common::outbox_serial().await;
	let pool = common::pool().await?;
	let ledger = common::seeded_ledger(&pool, "scope spill tests").await?;
	let notify = Arc::new(Notify::new());
	Some(Harness {
		store: PgScopeLedger::new(pool.clone()),
		scopes: PgCompartments::new(pool.clone()),
		relay: Relay::new(pool.clone(), ledger.clone(), Arc::new(piggybank_core::infrastructure::custody::StubCustody), notify.clone()),
		pool,
		ledger,
		notify,
		_serial: serial,
	})
}

fn ports<'a>(h: &'a Harness, grants: &'a Grants) -> ScopeLedgerPorts<'a> {
	ScopeLedgerPorts {
		grants,
		store: &h.store,
		holds: &h.store,
		events: &h.store,
		scopes: &h.scopes,
		ledger: h.ledger.as_ref(),
		relay: &h.notify,
	}
}

fn usdt(raw: &str) -> Usdt {
	Usdt::parse_decimal(raw).unwrap()
}

fn label(raw: &str) -> ScopeAccountLabel {
	ScopeAccountLabel::parse(raw).unwrap()
}

fn key() -> String {
	Uuid::new_v4().to_string()
}

fn subject_ref() -> SubjectRef {
	SubjectRef::parse(&format!("action:{}", Uuid::new_v4())).unwrap()
}

async fn own_scope(h: &Harness) -> ScopeId {
	let id = ScopeId::parse(&format!("s_{}", &Uuid::new_v4().simple().to_string()[..12])).unwrap();
	sqlx::query("INSERT INTO scopes (id, display_name) VALUES ($1, 'Spill scope')")
		.bind(id.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
	sqlx::query("INSERT INTO scope_policies (scope) VALUES ($1)").bind(id.as_str()).execute(&h.pool).await.unwrap();
	sqlx::query("INSERT INTO scope_accounts (scope, label, owner_client) VALUES ($1, 'fee', 'banking')")
		.bind(id.as_str())
		.execute(&h.pool)
		.await
		.unwrap();
	id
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
	let mandate_ports = MandatePorts {
		grants: &grants,
		store: &h.store,
		scopes: &h.scopes,
		relay: &h.notify,
	};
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
