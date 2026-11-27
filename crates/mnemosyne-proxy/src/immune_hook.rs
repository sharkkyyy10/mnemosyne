//! Bridge from confirmed false hits to the cache immune system, and its persistence.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::Result;
use mnemosyne_core::immune::Class;
use rusqlite::params;

use crate::metrics::inc;
use crate::server::{lock, now_secs, AppState};
use crate::store::Store;

/// Learn from a confirmed false hit between two templates, and persist the classes.
pub fn learn(st: &Arc<AppState>, tenant: &str, query_template: &str, cached_template: &str) {
    let mut immune = lock!(st.immune);
    if immune
        .learn(tenant, query_template, cached_template, now_secs())
        .is_none()
    {
        return;
    }
    inc(&st.metrics.antibodies);
    let classes: Vec<Class> = immune.classes().cloned().collect();
    drop(immune);
    if let Err(e) = save(&lock!(st.store), &classes) {
        tracing::warn!(error = %e, "cannot persist antibodies");
    }
}

/// Retire idle classes and persist the rest.
pub fn decay(st: &Arc<AppState>) {
    let mut immune = lock!(st.immune);
    if immune.decay(now_secs()).is_empty() {
        return;
    }
    let classes: Vec<Class> = immune.classes().cloned().collect();
    drop(immune);
    if let Err(e) = save(&lock!(st.store), &classes) {
        tracing::warn!(error = %e, "cannot persist antibodies");
    }
}

/// Replace the persisted classes (`antibodies(class_id, token_hmac, confirmations, last_fired)`).
pub fn save(store: &Store, classes: &[Class]) -> Result<()> {
    let conn = store.conn();
    conn.execute_batch("BEGIN; DELETE FROM antibodies; DELETE FROM antibody_tenants;")?;
    let result = (|| -> Result<()> {
        for c in classes {
            for t in &c.tokens {
                conn.execute(
                    "INSERT INTO antibodies (class_id, token_hmac, confirmations, last_fired) VALUES (?1, ?2, ?3, ?4)",
                    params![c.id, t.to_vec(), c.confirmations, c.last_fired as i64],
                )?;
            }
            for t in &c.tenants {
                conn.execute(
                    "INSERT OR IGNORE INTO antibody_tenants (class_id, tenant_hmac) VALUES (?1, ?2)",
                    params![c.id, t.to_vec()],
                )?;
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT;")?,
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            return Err(e);
        }
    }
    Ok(())
}

fn hash(v: Vec<u8>) -> Option<[u8; 32]> {
    v.try_into().ok()
}

/// Load the persisted classes.
pub fn load(store: &Store) -> Result<Vec<Class>> {
    let conn = store.conn();
    let mut classes: BTreeMap<u32, Class> = BTreeMap::new();
    let mut stmt =
        conn.prepare("SELECT class_id, token_hmac, confirmations, last_fired FROM antibodies")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, u32>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (id, token, confirmations, last_fired) = row?;
        let c = classes.entry(id).or_insert_with(|| Class {
            id,
            tokens: BTreeSet::new(),
            confirmations,
            tenants: BTreeSet::new(),
            last_fired: last_fired.max(0) as u64,
        });
        if let Some(t) = hash(token) {
            c.tokens.insert(t);
        }
    }
    let mut stmt = conn.prepare("SELECT class_id, tenant_hmac FROM antibody_tenants")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
    for row in rows {
        let (id, tenant) = row?;
        if let (Some(c), Some(t)) = (classes.get_mut(&id), hash(tenant)) {
            c.tenants.insert(t);
        }
    }
    Ok(classes.into_values().collect())
}
