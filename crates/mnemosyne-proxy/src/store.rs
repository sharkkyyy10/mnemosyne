//! SQLite storage with per-tenant AES-256-GCM encryption.
//!
//! Keys: `HKDF-SHA256(master = MNEMOSYNE_MASTER_KEY, info = tenant)`. Every encrypted
//! column is `nonce (96 random bits) || ciphertext`, and the associated data binds the
//! ciphertext to its tenant, entry id and column, so rows cannot be swapped.
//! Template texts and slot values are encrypted too, not only answers and vectors.

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Context, Result};
use hkdf::Hkdf;
use mnemosyne_core::cache::EntryMeta;
use mnemosyne_core::conformal::{Calibration, EmbeddedPair};
use mnemosyne_core::embed::Idf;
use mnemosyne_core::slots::SlotKey;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::Sha256;

/// Key derivation and authenticated encryption.
#[derive(Clone)]
pub struct Crypto {
    master: [u8; 32],
}

/// Tenant label used for data that belongs to no tenant (labels, shared entries).
pub const SYSTEM_TENANT: &str = "*";

impl Crypto {
    /// New crypto context from the master key.
    pub fn new(master: [u8; 32]) -> Self {
        Crypto { master }
    }

    /// Derive a 32-byte key for an `info` label.
    pub fn derive(&self, info: &str) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(b"mnemosyne-v1"), &self.master);
        let mut okm = [0u8; 32];
        // 32 bytes is always a valid HKDF-SHA256 output length.
        let _ = hk.expand(info.as_bytes(), &mut okm);
        okm
    }

    fn cipher(&self, tenant: &str) -> Result<Aes256Gcm> {
        Aes256Gcm::new_from_slice(&self.derive(&format!("tenant:{tenant}")))
            .map_err(|_| anyhow!("invalid key length"))
    }

    /// Encrypt for a tenant.
    pub fn seal(&self, tenant: &str, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("no randomness: {e}"))?;
        let ct = self
            .cipher(tenant)?
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| anyhow!("encryption failed"))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypt for a tenant; fails on the wrong tenant, wrong associated data or tampering.
    pub fn open(&self, tenant: &str, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < 12 + 16 {
            return Err(anyhow!("ciphertext too short"));
        }
        let (nonce, ct) = sealed.split_at(12);
        let nonce: [u8; 12] = nonce.try_into().map_err(|_| anyhow!("bad nonce"))?;
        self.cipher(tenant)?
            .decrypt(&Nonce::from(nonce), Payload { msg: ct, aad })
            .map_err(|_| anyhow!("decryption failed"))
    }
}

fn aad(tenant: &str, id: u64, column: &str) -> Vec<u8> {
    format!("{tenant}\u{0}{id}\u{0}{column}").into_bytes()
}

fn f32s_to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn bytes_to_f32s(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

/// An entry as loaded from disk.
pub struct LoadedEntry {
    /// Metadata for the engine.
    pub meta: EntryMeta,
    /// Template vector.
    pub vector: Vec<f32>,
}

/// The database.
pub struct Store {
    conn: Connection,
    crypto: Crypto,
}

const SCHEMA: &str = r"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE IF NOT EXISTS entries (
  tenant TEXT NOT NULL, id INTEGER NOT NULL, namespace INTEGER NOT NULL,
  template BLOB NOT NULL, slots_json BLOB NOT NULL, vector BLOB NOT NULL, payload BLOB NOT NULL,
  created INTEGER NOT NULL, expires INTEGER NOT NULL, hits INTEGER NOT NULL DEFAULT 0,
  shared INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (tenant, id)
);
CREATE INDEX IF NOT EXISTS entries_expires ON entries(expires);
CREATE TABLE IF NOT EXISTS pairs (
  id INTEGER PRIMARY KEY AUTOINCREMENT, sim REAL NOT NULL, same INTEGER NOT NULL,
  embedding BLOB NOT NULL, created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS calibration (id INTEGER PRIMARY KEY CHECK (id = 1), json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS idf (term_hash INTEGER PRIMARY KEY, df INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS budgets (
  tenant TEXT NOT NULL, month TEXT NOT NULL, spent_micro_eur INTEGER NOT NULL,
  PRIMARY KEY (tenant, month)
);
CREATE TABLE IF NOT EXISTS promotions (key_hmac BLOB NOT NULL, tenant_hmac BLOB NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS promotions_unique ON promotions(key_hmac, tenant_hmac);
CREATE TABLE IF NOT EXISTS antibodies (
  class_id INTEGER NOT NULL, token_hmac BLOB NOT NULL, confirmations INTEGER NOT NULL,
  last_fired INTEGER NOT NULL, PRIMARY KEY (class_id, token_hmac)
);
CREATE TABLE IF NOT EXISTS antibody_tenants (class_id INTEGER NOT NULL, tenant_hmac BLOB NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS antibody_tenants_unique ON antibody_tenants(class_id, tenant_hmac);
";

impl Store {
    /// Open (or create) the database at `path` (`:memory:` for tests).
    pub fn open(path: &Path, crypto: Crypto) -> Result<Store> {
        let conn =
            Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.execute_batch(SCHEMA).context("cannot create schema")?;
        Ok(Store { conn, crypto })
    }

    /// The crypto context.
    pub fn crypto(&self) -> &Crypto {
        &self.crypto
    }

    /// Raw connection (for modules that own their tables).
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Store an entry with its encrypted answer payload.
    pub fn put_entry(&self, meta: &EntryMeta, vector: &[f32], payload: &[u8]) -> Result<()> {
        let t = meta.tenant.as_str();
        let c = &self.crypto;
        let slots = serde_json::to_vec(&meta.slots)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO entries (tenant, id, namespace, template, slots_json, vector, payload, created, expires, hits, shared)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
            params![
                t,
                meta.id as i64,
                meta.namespace as i64,
                c.seal(t, &aad(t, meta.id, "template"), meta.template.as_bytes())?,
                c.seal(t, &aad(t, meta.id, "slots"), &slots)?,
                c.seal(t, &aad(t, meta.id, "vector"), &f32s_to_bytes(vector))?,
                c.seal(t, &aad(t, meta.id, "payload"), payload)?,
                meta.created as i64,
                meta.expires as i64,
                meta.shared,
            ],
        )?;
        Ok(())
    }

    /// Decrypted answer payload of an entry.
    pub fn payload(&self, tenant: &str, id: u64) -> Result<Option<Vec<u8>>> {
        let row: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT payload FROM entries WHERE tenant = ?1 AND id = ?2",
                params![tenant, id as i64],
                |r| r.get(0),
            )
            .optional()?;
        row.map(|sealed| {
            self.crypto
                .open(tenant, &aad(tenant, id, "payload"), &sealed)
        })
        .transpose()
    }

    /// Increment the hit counter of an entry.
    pub fn record_hit(&self, tenant: &str, id: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE entries SET hits = hits + 1 WHERE tenant = ?1 AND id = ?2",
            params![tenant, id as i64],
        )?;
        Ok(())
    }

    /// Delete an entry.
    pub fn delete_entry(&self, tenant: &str, id: u64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM entries WHERE tenant = ?1 AND id = ?2",
            params![tenant, id as i64],
        )?;
        Ok(())
    }

    /// Delete every entry of a tenant; returns the number removed.
    pub fn flush_tenant(&self, tenant: &str) -> Result<usize> {
        Ok(self
            .conn
            .execute("DELETE FROM entries WHERE tenant = ?1", params![tenant])?)
    }

    /// Delete expired entries; returns the number removed.
    pub fn purge_expired(&self, now: u64) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM entries WHERE expires <= ?1",
            params![now as i64],
        )?)
    }

    /// Load and decrypt every live entry. Rows that fail to decrypt are skipped and counted.
    pub fn load_entries(&self, now: u64) -> Result<(Vec<LoadedEntry>, usize)> {
        let mut stmt = self.conn.prepare(
            "SELECT tenant, id, namespace, template, slots_json, vector, created, expires, shared
             FROM entries WHERE expires > ?1",
        )?;
        let rows = stmt.query_map(params![now as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, Vec<u8>>(5)?,
                r.get::<_, i64>(6)? as u64,
                r.get::<_, i64>(7)? as u64,
                r.get::<_, bool>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        let mut failed = 0;
        for row in rows {
            let (tenant, id, namespace, template, slots, vector, created, expires, shared) = row?;
            let c = &self.crypto;
            let decoded = (|| -> Result<LoadedEntry> {
                let template = String::from_utf8(c.open(
                    &tenant,
                    &aad(&tenant, id, "template"),
                    &template,
                )?)?;
                let slots: SlotKey = serde_json::from_slice(&c.open(
                    &tenant,
                    &aad(&tenant, id, "slots"),
                    &slots,
                )?)?;
                let vector =
                    bytes_to_f32s(&c.open(&tenant, &aad(&tenant, id, "vector"), &vector)?);
                Ok(LoadedEntry {
                    meta: EntryMeta {
                        id,
                        tenant: tenant.clone(),
                        namespace,
                        template,
                        slots,
                        created,
                        expires,
                        shared,
                    },
                    vector,
                })
            })();
            match decoded {
                Ok(e) => out.push(e),
                Err(_) => failed += 1,
            }
        }
        Ok((out, failed))
    }

    /// Append a labelled pair (the embedding is encrypted with the system key).
    pub fn add_pair(&self, pair: &EmbeddedPair, now: u64) -> Result<()> {
        let sealed = self
            .crypto
            .seal(SYSTEM_TENANT, b"pair", &f32s_to_bytes(&pair.embedding))?;
        self.conn.execute(
            "INSERT INTO pairs (sim, same, embedding, created) VALUES (?1, ?2, ?3, ?4)",
            params![f64::from(pair.sim), pair.same_answer, sealed, now as i64],
        )?;
        Ok(())
    }

    /// Every labelled pair.
    pub fn pairs(&self) -> Result<Vec<EmbeddedPair>> {
        let mut stmt = self
            .conn
            .prepare("SELECT sim, same, embedding FROM pairs ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, f64>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (sim, same, emb) = row?;
            if let Ok(plain) = self.crypto.open(SYSTEM_TENANT, b"pair", &emb) {
                out.push(EmbeddedPair {
                    sim: sim as f32,
                    same_answer: same,
                    embedding: bytes_to_f32s(&plain),
                });
            }
        }
        Ok(out)
    }

    /// Save the calibration.
    pub fn save_calibration(&self, cal: &Calibration) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO calibration (id, json) VALUES (1, ?1)",
            params![serde_json::to_string(cal)?],
        )?;
        Ok(())
    }

    /// Load the calibration, if any.
    pub fn calibration(&self) -> Result<Option<Calibration>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM calibration WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?;
        json.map(|j| serde_json::from_str(&j).context("corrupt calibration"))
            .transpose()
    }

    /// Persist the idf table.
    pub fn save_idf(&mut self, idf: &Idf) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM idf", [])?;
        {
            let mut stmt = tx.prepare("INSERT INTO idf (term_hash, df) VALUES (?1, ?2)")?;
            for (term, df) in idf.rows() {
                stmt.execute(params![term as i64, df])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('idf_docs', ?1)",
            params![idf.docs.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Load the idf table.
    pub fn idf(&self) -> Result<Idf> {
        let mut idf = Idf::default();
        let mut stmt = self.conn.prepare("SELECT term_hash, df FROM idf")?;
        for row in stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, u32>(1)?))
        })? {
            let (t, d) = row?;
            idf.df.insert(t, d);
        }
        let docs: Option<String> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'idf_docs'", [], |r| {
                r.get(0)
            })
            .optional()?;
        idf.docs = docs.and_then(|d| d.parse().ok()).unwrap_or(0);
        Ok(idf)
    }

    /// Monthly spend of a tenant in micro-euros.
    pub fn spent(&self, tenant: &str, month: &str) -> Result<u64> {
        let v: Option<i64> = self
            .conn
            .query_row(
                "SELECT spent_micro_eur FROM budgets WHERE tenant = ?1 AND month = ?2",
                params![tenant, month],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0).max(0) as u64)
    }

    /// Add to a tenant's monthly spend.
    pub fn add_spend(&self, tenant: &str, month: &str, micro_eur: u64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO budgets (tenant, month, spent_micro_eur) VALUES (?1, ?2, ?3)
             ON CONFLICT(tenant, month) DO UPDATE SET spent_micro_eur = spent_micro_eur + excluded.spent_micro_eur",
            params![tenant, month, micro_eur as i64],
        )?;
        Ok(())
    }
}

impl mnemosyne_core::promotion::PromotionBackend for Store {
    fn insert(&mut self, key: [u8; 32], tenant: [u8; 32]) {
        let r = self.conn.execute(
            "INSERT OR IGNORE INTO promotions (key_hmac, tenant_hmac) VALUES (?1, ?2)",
            params![key.to_vec(), tenant.to_vec()],
        );
        if let Err(e) = r {
            tracing::warn!(error = %e, "cannot record promotion observation");
        }
    }

    fn distinct(&self, key: &[u8; 32]) -> usize {
        self.conn
            .query_row(
                "SELECT COUNT(DISTINCT tenant_hmac) FROM promotions WHERE key_hmac = ?1",
                params![key.to_vec()],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n.max(0) as usize)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mnemosyne_core::slots::SlotKind;

    fn store() -> Store {
        Store::open(Path::new(":memory:"), Crypto::new([7u8; 32])).unwrap()
    }

    #[test]
    fn encryption_round_trip_and_wrong_tenant_fails() {
        let c = Crypto::new([1u8; 32]);
        let sealed = c.seal("acme", b"ctx", b"the answer").unwrap();
        assert_eq!(c.open("acme", b"ctx", &sealed).unwrap(), b"the answer");
        assert!(
            c.open("globex", b"ctx", &sealed).is_err(),
            "wrong tenant key must fail"
        );
        assert!(
            c.open("acme", b"other", &sealed).is_err(),
            "wrong associated data must fail"
        );
        let mut tampered = sealed.clone();
        tampered[20] ^= 1;
        assert!(c.open("acme", b"ctx", &tampered).is_err());
        assert_ne!(
            c.seal("acme", b"ctx", b"x").unwrap(),
            c.seal("acme", b"ctx", b"x").unwrap(),
            "random nonces"
        );
        assert_ne!(c.derive("tenant:a"), c.derive("tenant:b"));
        assert!(
            Crypto::new([2u8; 32])
                .open("acme", b"ctx", &sealed)
                .is_err(),
            "wrong master key must fail"
        );
    }

    #[test]
    fn entries_round_trip_encrypted() {
        let s = store();
        let meta = EntryMeta {
            id: u64::MAX - 3,
            tenant: "acme".into(),
            namespace: 42,
            template: "what is the refund policy for {COUNTRY}".into(),
            slots: vec![(SlotKind::Country, "FR".into())],
            created: 1,
            expires: 1000,
            shared: false,
        };
        s.put_entry(&meta, &[0.5, -0.25], b"{\"answer\":1}")
            .unwrap();
        let raw: Vec<u8> = s
            .conn
            .query_row("SELECT template FROM entries", [], |r| r.get(0))
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&raw).contains("refund"),
            "template must be encrypted at rest"
        );
        let (loaded, failed) = s.load_entries(10).unwrap();
        assert_eq!((loaded.len(), failed), (1, 0));
        assert_eq!(loaded[0].meta, meta);
        assert_eq!(loaded[0].vector, vec![0.5, -0.25]);
        assert_eq!(
            s.payload("acme", meta.id).unwrap().unwrap(),
            b"{\"answer\":1}"
        );
        assert!(s.payload("globex", meta.id).unwrap().is_none());
        assert!(
            s.load_entries(1000).unwrap().0.is_empty(),
            "expired rows are not loaded"
        );
        assert_eq!(s.purge_expired(1000).unwrap(), 1);
    }

    #[test]
    fn budgets_pairs_idf_calibration() {
        let mut s = store();
        s.add_spend("acme", "2026-11", 5).unwrap();
        s.add_spend("acme", "2026-11", 7).unwrap();
        assert_eq!(s.spent("acme", "2026-11").unwrap(), 12);
        assert_eq!(s.spent("acme", "2026-12").unwrap(), 0);
        s.add_pair(
            &EmbeddedPair {
                sim: 0.9,
                same_answer: false,
                embedding: vec![1.0, 2.0],
            },
            1,
        )
        .unwrap();
        assert_eq!(s.pairs().unwrap()[0].embedding, vec![1.0, 2.0]);
        let mut idf = Idf {
            docs: 3,
            ..Default::default()
        };
        idf.df.insert(u64::MAX, 2);
        s.save_idf(&idf).unwrap();
        assert_eq!(s.idf().unwrap(), idf);
        let cal = Calibration::initial(0.01, 0.95, 0.8);
        s.save_calibration(&cal).unwrap();
        assert_eq!(s.calibration().unwrap(), Some(cal));
    }
}
