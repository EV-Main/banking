use std::sync::Arc;

use domain::{
	money::Usdt,
	scope_ledger::Grants,
	scopes::{ScopeAccountLabel, ScopeId},
};
use piggybank_core::{
	application::{scope_ledger::ScopeLedgerPorts, scope_mandates::MandatePorts},
	infrastructure::{compartments::PgCompartments, custody::StubCustody, relay::Relay, scope_ledger::PgScopeLedger},
	ports::ledger::Ledger,
};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

pub struct Harness {
	pub pool: PgPool,
	pub ledger: Arc<dyn Ledger>,
	pub store: PgScopeLedger,
	pub scopes: PgCompartments,
	pub relay: Relay,
	pub notify: Arc<Notify>,
	_serial: tokio::sync::MutexGuard<'static, ()>,
}

pub async fn harness(skipping: &str) -> Option<Harness> {
	let serial = super::outbox_serial().await;
	let pool = super::pool().await?;
	let ledger = super::seeded_ledger(&pool, skipping).await?;
	let notify = Arc::new(Notify::new());
	Some(Harness {
		store: PgScopeLedger::new(pool.clone()),
		scopes: PgCompartments::new(pool.clone()),
		relay: Relay::new(pool.clone(), ledger.clone(), Arc::new(StubCustody), notify.clone()),
		pool,
		ledger,
		notify,
		_serial: serial,
	})
}

pub fn ports<'a>(h: &'a Harness, grants: &'a Grants) -> ScopeLedgerPorts<'a> {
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

pub fn mandate_ports<'a>(h: &'a Harness, grants: &'a Grants) -> MandatePorts<'a> {
	MandatePorts {
		grants,
		store: &h.store,
		scopes: &h.scopes,
		relay: &h.notify,
	}
}

pub fn usdt(raw: &str) -> Usdt {
	Usdt::parse_decimal(raw).unwrap()
}

pub fn label(raw: &str) -> ScopeAccountLabel {
	ScopeAccountLabel::parse(raw).unwrap()
}

pub fn key() -> String {
	Uuid::new_v4().to_string()
}

/// A scope of the test's own, active, with the default policy and banking's fee collector —
/// what the scope stream leaves behind when it registers a scope.
pub async fn own_scope(h: &Harness, prefix: &str, display_name: &str) -> ScopeId {
	let id = ScopeId::parse(&format!("{prefix}_{}", &Uuid::new_v4().simple().to_string()[..12])).unwrap();
	sqlx::query("INSERT INTO scopes (id, display_name) VALUES ($1, $2)")
		.bind(id.as_str())
		.bind(display_name)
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
