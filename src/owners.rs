use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use pbkdf2::pbkdf2_hmac;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::protocol::{constant_time_eq, MAX_OWNERS, MAX_OWNER_NAME, MAX_PASSWORD, MIN_PASSWORD};

const ROUNDS: u32 = 600_000;
const DIGEST_LEN: usize = 32;
/// The two founding operator accounts: full admin, immune to the
/// self-signup cap and deletable only by another admin via the API.
pub const ADMIN_NAMES: [&str; 2] = ["doug", "aaron"];

#[derive(Debug, Clone, Serialize)]
pub struct Owner {
    pub name: String,
    pub created_at: f64,
    /// Account email (signup field). Optional today; email verification and
    /// password-reset mail will attach to it once the mail service is live
    /// (Doug, Dec 16: "when you sign up for a password and password reset
    /// ... through email, I'll get that working shortly").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    salt: String,
    digest: String,
    created_at: f64,
    /// SHA-256 of the current dashboard session token (set on owner login,
    /// cleared on logout / password reset / deletion). None = no active
    /// session. Persisted, so sessions survive server restarts.
    #[serde(default)]
    session_hash: Option<String>,
    /// Account email, captured at signup. Optional — older records and
    /// admin-created accounts may not have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
}

impl Record {
    fn valid(&self) -> bool {
        !self.salt.is_empty()
            && self.digest.len() == DIGEST_LEN * 2
            && self.digest.chars().all(|c| c.is_ascii_hexdigit())
            && self.created_at.is_finite()
            && self.created_at > 0.0
    }

    fn verify(&self, password: &str) -> bool {
        hex::decode(&self.digest)
            .is_ok_and(|stored| constant_time_eq(&hash(password, &self.salt), &stored))
    }
}

#[derive(Debug)]
pub enum RegistryError {
    Invalid(String),
    Conflict(String),
    Io(String),
}

impl RegistryError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::Io(_) => 500,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "invalid_owner",
            Self::Conflict(_) => "owner_conflict",
            Self::Io(_) => "registry_error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Invalid(m) | Self::Conflict(m) | Self::Io(m) => m.clone(),
        }
    }
}

fn hash(password: &str, salt: &str) -> [u8; DIGEST_LEN] {
    let mut out = [0u8; DIGEST_LEN];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), ROUNDS, &mut out);
    out
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or_default()
}

fn valid_name(raw: &str) -> Option<String> {
    let name = raw.trim().to_lowercase();
    if name.is_empty() || name.len() > MAX_OWNER_NAME {
        return None;
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return None;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        .then_some(name)
}

fn valid_password(password: &str) -> Option<&str> {
    let ok = (MIN_PASSWORD..=MAX_PASSWORD).contains(&password.len())
        && password.is_ascii()
        && password.bytes().all(|b| (0x20..=0x7e).contains(&b));
    ok.then_some(password)
}

/// Loose email sanity check for the signup field: one @, a dot in the
/// domain, no spaces. Deliberately permissive — a strict RFC parser would
/// reject real addresses; verification (when the mail service lands) is the
/// real gate, not the format check here.
fn valid_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_lowercase();
    if email.is_empty() || email.len() > 254 || email.contains(' ') {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return None;
    }
    if !domain.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return None;
    }
    Some(email)
}

#[derive(Default)]
struct Inner {
    records: HashMap<String, Record>,
}

pub struct Registry {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl Registry {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let registry = Self { path: path.as_ref().to_path_buf(), inner: Mutex::new(Inner::default()) };
        registry.load()?;
        Ok(registry)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn load(&self) -> Result<(), RegistryError> {
        if !self.path.exists() {
            return Ok(());
        }
        let text = fs::read_to_string(&self.path)
            .map_err(|e| RegistryError::Io(format!("cannot read {}: {e}", self.path.display())))?;
        let data: HashMap<String, Record> = serde_json::from_str(&text).map_err(|_| {
            RegistryError::Io(format!("the owner registry at {} is corrupt", self.path.display()))
        })?;
        let mut inner = self.lock();
        for (name, record) in data {
            let normalized = valid_name(&name);
            if normalized.is_none() || !record.valid() {
                return Err(RegistryError::Io(format!(
                    "the owner registry at {} has a malformed entry", self.path.display())));
            }
            inner.records.insert(normalized.unwrap(), record);
        }
        Ok(())
    }

    fn save(&self, inner: &Inner) -> Result<(), RegistryError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| RegistryError::Io(format!("cannot create {}: {e}", parent.display())))?;
        }
        let text = serde_json::to_string_pretty(&inner.records).map_err(|e| RegistryError::Io(e.to_string()))?;
        let temporary = self.path.with_extension("tmp");
        fs::write(&temporary, text.as_bytes())
            .map_err(|e| RegistryError::Io(format!("cannot write {}: {e}", temporary.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))
                .map_err(|e| RegistryError::Io(format!("cannot secure {}: {e}", temporary.display())))?;
        }
        fs::rename(&temporary, &self.path)
            .map_err(|e| RegistryError::Io(format!("cannot replace {}: {e}", self.path.display())))?;
        Ok(())
    }

    pub fn list(&self) -> Vec<Owner> {
        let inner = self.lock();
        let mut owners: Vec<Owner> = inner.records.iter()
            .map(|(name, record)| Owner { name: name.clone(), created_at: record.created_at, email: record.email.clone() })
            .collect();
        owners.sort_by(|a, b| a.name.cmp(&b.name));
        owners
    }

    pub fn get(&self, name: &str) -> Option<Owner> {
        let inner = self.lock();
        inner.records.get(name)
            .map(|record| Owner { name: name.to_string(), created_at: record.created_at, email: record.email.clone() })
    }

    pub fn create(&self, raw_name: &str, password: &str) -> Result<Owner, RegistryError> {
        let name = valid_name(raw_name).ok_or_else(|| RegistryError::Invalid(format!(
            "owner names use 1-{MAX_OWNER_NAME} characters, starting alphanumeric, then lowercase letters, digits, dot, dash or underscore")))?;
        let password = valid_password(password).ok_or_else(|| RegistryError::Invalid(format!(
            "passwords must be {MIN_PASSWORD}-{MAX_PASSWORD} printable ASCII characters")))?;
        self.create_internal(name, password, None)
    }

    /// Shared creation path for admin-created and self-signup accounts.
    /// Self-signups count against MAX_OWNERS; founding accounts (doug,
    /// aaron) are exempt so a full registry never locks out the owners.
    fn create_internal(&self, name: String, password: &str, email: Option<String>) -> Result<Owner, RegistryError> {
        let mut inner = self.lock();
        if inner.records.contains_key(&name) {
            return Err(RegistryError::Conflict("that owner name is already registered".into()));
        }
        let is_founding = ADMIN_NAMES.contains(&name.as_str());
        if inner.records.len() >= MAX_OWNERS && !is_founding {
            return Err(RegistryError::Invalid(format!("at most {MAX_OWNERS} owners are registered")));
        }
        let salt = Uuid::new_v4().simple().to_string();
        let digest = hex::encode(hash(password, &salt));
        let created_at = now();
        inner.records.insert(name.clone(), Record { salt, digest, created_at, session_hash: None, email: email.clone() });
        self.save(&inner)?;
        Ok(Owner { name, created_at, email })
    }

    /// Self-signup: any new visitor can create their own account (Doug,
    /// Dec 16: "every non-emitting user should have the ability to create
    /// an ID and password"). Email verification is not wired up yet, so
    /// signup is open; founding names can never be self-registered.
    pub fn signup(&self, raw_name: &str, password: &str, raw_email: Option<&str>) -> Result<(Owner, String), RegistryError> {
        let name = valid_name(raw_name).ok_or_else(|| RegistryError::Invalid(format!(
            "owner names use 1-{MAX_OWNER_NAME} characters, starting alphanumeric, then lowercase letters, digits, dot, dash or underscore")))?;
        if ADMIN_NAMES.contains(&name.as_str()) {
            return Err(RegistryError::Conflict("that name is reserved".into()));
        }
        let password = valid_password(password).ok_or_else(|| RegistryError::Invalid(format!(
            "passwords must be {MIN_PASSWORD}-{MAX_PASSWORD} printable ASCII characters")))?;
        // Email is captured when provided (format-checked loosely); when the
        // mail service goes live it becomes the verification/reset channel.
        let email = match raw_email {
            Some(raw) if !raw.trim().is_empty() => Some(
                valid_email(raw).ok_or_else(|| RegistryError::Invalid(
                    "that email address does not look right".to_string()))?),
            _ => None,
        };
        // Create the record and issue the dashboard session in one pass:
        // the password was validated (not yet hashed) seconds ago, so
        // re-verifying it through login() would burn another full PBKDF2
        // round for nothing.
        let mut inner = self.lock();
        if inner.records.contains_key(&name) {
            return Err(RegistryError::Conflict("that owner name is already registered".into()));
        }
        let salt = Uuid::new_v4().simple().to_string();
        let digest = hex::encode(hash(password, &salt));
        let created_at = now();
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let session_hash = sha256_hex(&token);
        inner.records.insert(name.clone(), Record {
            salt, digest, created_at, session_hash: Some(session_hash), email: email.clone(),
        });
        self.save(&inner)?;
        Ok((Owner { name, created_at, email }, token))
    }

    pub fn delete(&self, name: &str) -> Result<(), RegistryError> {
        let mut inner = self.lock();
        if inner.records.remove(name).is_none() {
            return Err(RegistryError::Invalid("no such owner".into()));
        }
        self.save(&inner)
    }

    pub fn reset_password(&self, name: &str, password: &str) -> Result<(), RegistryError> {
        let password = valid_password(password).ok_or_else(|| RegistryError::Invalid(format!(
            "passwords must be {MIN_PASSWORD}-{MAX_PASSWORD} printable ASCII characters")))?;
        let mut inner = self.lock();
        if !inner.records.contains_key(name) {
            return Err(RegistryError::Invalid("no such owner".into()));
        }
        let salt = Uuid::new_v4().simple().to_string();
        let digest = hex::encode(hash(password, &salt));
        let created_at = inner.records[name].created_at;
        let email = inner.records[name].email.clone();
        inner.records.insert(name.to_string(), Record { salt, digest, created_at, session_hash: None, email });
        self.save(&inner)
    }

    /// Owner dashboard login: verify the password and issue a session token.
    /// The token is returned once (only its SHA-256 hash is stored); a new
    /// login replaces any previous session for this owner. None = bad name
    /// or password.
    pub fn login(&self, name: &str, password: &str) -> Option<(Owner, String)> {
        let name = valid_name(name)?;
        let mut inner = self.lock();
        let record = inner.records.get_mut(&name)?;
        if !record.verify(password) {
            return None;
        }
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        record.session_hash = Some(sha256_hex(&token));
        let created_at = record.created_at;
        let email = record.email.clone();
        self.save(&inner).ok()?;
        Some((Owner { name, created_at, email }, token))
    }

    /// Clear the owner's active dashboard session (logout).
    pub fn clear_session(&self, name: &str) {
        let mut inner = self.lock();
        if let Some(record) = inner.records.get_mut(name) {
            if record.session_hash.take().is_some() {
                let _ = self.save(&inner);
            }
        }
    }

    /// Resolve a dashboard session cookie token to its owner, if valid.
    pub fn resolve_session(&self, token: &str) -> Option<Owner> {
        if token.is_empty() {
            return None;
        }
        let hash = sha256_hex(token);
        let inner = self.lock();
        inner.records.iter()
            .find(|(_, record)| record.session_hash.as_deref() == Some(hash.as_str()))
            .map(|(name, record)| Owner { name: name.clone(), created_at: record.created_at, email: record.email.clone() })
    }
}
