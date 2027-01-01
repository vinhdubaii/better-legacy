//! Against an in-memory Ely.by.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::injector::{API_ROOT, LATEST_URL, sha256};
use super::*;
use crate::fetch::{BoxError, FetchResult};
use crate::settings::Settings;

const UUID: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "very-secret-token";
const NEW_TOKEN: &str = "very-secret-token-2";
const PASSWORD: &str = "correct horse";
const JAR: &[u8] = b"a jar";

/// Answers posts in the order given, and serves files.
#[derive(Default)]
struct Fake {
    answers: Mutex<VecDeque<(u16, Value)>>,
    posts: Mutex<Vec<(String, Value)>>,
    files: Mutex<HashMap<&'static str, Vec<u8>>>,
}

impl AuthNetwork for &Fake {
    async fn post(
        &self,
        url: &str,
        json: Zeroizing<Vec<u8>>,
    ) -> std::result::Result<HttpAnswer, BoxError> {
        let body = serde_json::from_slice(&json).unwrap();
        self.posts.lock().unwrap().push((url.to_owned(), body));
        let (status, body) = self.answers.lock().unwrap().pop_front().ok_or("offline")?;
        Ok(HttpAnswer {
            status,
            body: body.to_string().into_bytes(),
        })
    }
}

impl Fetch for &Fake {
    async fn get(&self, url: &str) -> FetchResult {
        let file = self.files.lock().unwrap().get(url).cloned();
        file.ok_or_else(|| "offline".into())
    }
}

/// Not encryption, only enough to show that the store goes through it.
struct Xor(u8);

impl Protector for Xor {
    fn protect(&self, plain: &[u8]) -> std::io::Result<Vec<u8>> {
        Ok(plain.iter().map(|byte| byte ^ self.0).collect())
    }

    fn unprotect(&self, sealed: &[u8]) -> std::io::Result<Vec<u8>> {
        self.protect(sealed)
    }
}

impl Fake {
    fn with_files() -> Self {
        let fake = Self::default();
        let latest = json!({
            "version": "1.2.8", "download_url": "jar",
            "checksums": { "sha256": sha256(JAR) }
        });
        let mut files = fake.files.lock().unwrap();
        files.insert(LATEST_URL, latest.to_string().into_bytes());
        files.insert("jar", JAR.to_vec());
        files.insert(API_ROOT, br#"{"signaturePublickey":"key"}"#.to_vec());
        drop(files);
        fake
    }

    fn answer(&self, status: u16, body: Value) {
        self.answers.lock().unwrap().push_back((status, body));
    }

    fn go_offline(&self) {
        self.answers.lock().unwrap().clear();
        self.files.lock().unwrap().clear();
    }

    fn actions(&self) -> Vec<String> {
        let posts = self.posts.lock().unwrap();
        let action = |(url, _): &(String, Value)| url.rsplit('/').next().unwrap().to_owned();
        posts.iter().map(action).collect()
    }
}

fn profile(token: &str) -> Value {
    json!({ "accessToken": token, "clientToken": "c",
            "selectedProfile": { "id": UUID, "name": "Alex" } })
}

fn refusal(message: &str) -> Value {
    json!({ "error": "ForbiddenOperationException", "errorMessage": message })
}

fn accounts<'a>(root: &Path, fake: &'a Fake) -> Accounts<&'a Fake, Xor> {
    Accounts::with(&root.join("data dir"), fake, Xor(0x5a))
}

fn password() -> Zeroizing<String> {
    Zeroizing::new(PASSWORD.to_owned())
}

async fn signed_in(root: &Path, fake: &Fake) -> Account {
    fake.answer(200, profile(TOKEN));
    let accounts = accounts(root, fake);
    accounts.sign_in("alex", password(), None).await.unwrap()
}

fn every_file(dir: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(every_file(&path));
        } else {
            all.extend(fs::read(path).unwrap());
        }
    }
    all
}

#[tokio::test]
async fn signing_in_and_playing_adds_the_agent_only_for_ely() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    let account = signed_in(root.path(), &fake).await;
    assert_eq!(
        (account.name.as_str(), account.kind),
        ("Alex", AccountKind::Ely)
    );

    fake.answer(200, json!({}));
    let player = accounts(root.path(), &fake).player(&account).await.unwrap();

    assert_eq!(player.session.access_token, TOKEN);
    assert_eq!(player.session.uuid, UUID);
    assert_eq!(player.session.user_type, "msa");
    assert_eq!(player.notice, None);
    let jar = root
        .path()
        .join("data dir")
        .join("authlib-injector")
        .join("authlib-injector-1.2.8.jar");
    assert_eq!(
        player.jvm_arguments,
        [format!("-javaagent:{}=ely.by", jar.display())]
    );
    assert_eq!(fake.actions(), ["authenticate", "validate"]);

    let offline = Account {
        kind: AccountKind::Offline,
        name: "Steve".to_owned(),
        uuid: None,
    };
    let player = accounts(root.path(), &fake).player(&offline).await.unwrap();
    assert!(player.jvm_arguments.is_empty());
}

#[tokio::test]
async fn a_wrong_password_saves_nothing() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    fake.answer(
        401,
        refusal("Invalid credentials. Invalid username or password."),
    );

    let result = accounts(root.path(), &fake)
        .sign_in("alex", password(), None)
        .await;

    let error = result.unwrap_err();
    assert!(matches!(&error, Error::ElyRefused(message) if message.starts_with("Invalid")));
    assert!(!format!("{error:?}").contains(PASSWORD));
    assert!(
        !root
            .path()
            .join("data dir/ely")
            .join(format!("{UUID}.token"))
            .exists()
    );
}

#[tokio::test]
async fn the_two_factor_code_is_appended_to_the_password() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let accounts = accounts(root.path(), &fake);
    fake.answer(401, refusal("Account protected with two factor auth."));

    let first = accounts.sign_in("alex", password(), None).await;
    assert!(matches!(first, Err(Error::TwoFactorRequired)));

    fake.answer(200, profile(TOKEN));
    accounts
        .sign_in("alex", password(), Some("123456"))
        .await
        .unwrap();

    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[1].1["password"], format!("{PASSWORD}:123456"));
    assert_eq!(posts[0].1["clientToken"], posts[1].1["clientToken"]);
    let saved = every_file(root.path());
    assert!(!String::from_utf8_lossy(&saved).contains(PASSWORD));
}

#[tokio::test]
async fn an_invalid_token_is_refreshed_and_saved() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    let account = signed_in(root.path(), &fake).await;

    fake.answer(401, refusal("Token expired."));
    fake.answer(200, profile(NEW_TOKEN));
    let player = accounts(root.path(), &fake).player(&account).await.unwrap();
    assert_eq!(player.session.access_token, NEW_TOKEN);

    fake.answer(200, json!({}));
    let player = accounts(root.path(), &fake).player(&account).await.unwrap();
    assert_eq!(player.session.access_token, NEW_TOKEN);
}

#[tokio::test]
async fn a_refused_refresh_or_unreadable_token_asks_to_sign_in_again() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    let account = signed_in(root.path(), &fake).await;

    fake.answer(401, refusal("Token expired."));
    fake.answer(401, refusal("Invalid token."));
    let result = accounts(root.path(), &fake).player(&account).await;
    assert!(matches!(result, Err(Error::SignInAgain(name)) if name == "Alex"));

    // Saved by another Windows user, say.
    let other = Accounts::with(&root.path().join("data dir"), &fake, Xor(0x33));
    let result = other.player(&account).await;
    assert!(matches!(result, Err(Error::SignInAgain(_))));
}

#[tokio::test]
async fn an_unreachable_ely_plays_with_what_was_saved() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    let account = signed_in(root.path(), &fake).await;
    fake.answer(200, json!({}));
    accounts(root.path(), &fake).player(&account).await.unwrap();

    fake.go_offline();
    let player = accounts(root.path(), &fake).player(&account).await.unwrap();

    assert_eq!(player.session.access_token, TOKEN);
    assert!(player.notice.unwrap().contains("could not be reached"));
    assert!(player.jvm_arguments[0].ends_with(&format!(".jar={API_ROOT}")));
    assert!(player.jvm_arguments[1].starts_with("-Dauthlibinjector.yggdrasil.prefetched="));
}

#[tokio::test]
async fn a_jar_with_the_wrong_sha256_is_not_used() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    fake.files
        .lock()
        .unwrap()
        .insert("jar", b"tampered".to_vec());
    let account = signed_in(root.path(), &fake).await;

    fake.answer(200, json!({}));
    let result = accounts(root.path(), &fake).player(&account).await;

    assert!(matches!(result, Err(Error::InjectorMismatch { .. })));
    assert!(!root.path().join("data dir/authlib-injector").exists());
}

#[tokio::test]
async fn the_token_is_not_in_debug_output_or_settings_and_removal_deletes_it() {
    let root = tempfile::tempdir().unwrap();
    let fake = Fake::with_files();
    let account = signed_in(root.path(), &fake).await;
    let mut settings = Settings::default();
    settings.add(account.clone());
    settings.save(root.path()).unwrap();
    fake.answer(200, json!({}));
    let player = accounts(root.path(), &fake).player(&account).await.unwrap();

    assert!(!format!("{player:?} {account:?} {settings:?}").contains(TOKEN));
    // No file holds it readable, the settings included.
    assert!(!String::from_utf8_lossy(&every_file(root.path())).contains(TOKEN));

    fake.answer(200, json!({}));
    accounts(root.path(), &fake).remove(&account).await.unwrap();
    assert_eq!(fake.actions().last().unwrap(), "invalidate");
    assert!(
        !root
            .path()
            .join("data dir/ely")
            .join(format!("{UUID}.token"))
            .exists()
    );
}

#[cfg(windows)]
#[test]
fn windows_encrypts_and_decrypts() {
    let sealed = Dpapi.protect(TOKEN.as_bytes()).unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains(TOKEN));
    assert_eq!(Dpapi.unprotect(&sealed).unwrap(), TOKEN.as_bytes());
    assert!(Dpapi.unprotect(b"not sealed").is_err());
}
