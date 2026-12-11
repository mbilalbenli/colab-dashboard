//! The permanent Drive login with a user-owned Google OAuth client (`drive_client_id` /
//! `drive_client_secret`). A fake `rclone` stands in for the real one: no browser, no network.

use super::*;
use crate::config::AppConfig;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

// Fixtures are deliberately not shaped like real Google credentials.
const CLIENT_ID: &str = "fixture-client-id.apps.example";
const CLIENT_SECRET: &str = "fixture-client-secret-value";

struct Fake {
    dir: PathBuf,
}

impl Fake {
    /// `mode`: `ok` (writes a config with a token), `no-token` (rclone's state when the browser
    /// step never finished), `fail` (exits 1 and echoes its environment secret), `hang`.
    fn new(mode: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("cd-rclone-fake-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = format!(
            r#"#!/bin/sh
[ "$1" = "--fake-probe" ] && exit 0
dir='{dir}'
printf '%s\n' "$@" > "$dir/argv.txt"
printf 'id=%s\nsecret=%s\n' "${{RCLONE_DRIVE_CLIENT_ID-<unset>}}" "${{RCLONE_DRIVE_CLIENT_SECRET-<unset>}}" > "$dir/env.txt"
echo $$ > "$dir/pid"
conf=''
prev=''
for a in "$@"; do
  if [ "$prev" = "--config" ]; then conf="$a"; fi
  prev="$a"
done
case '{mode}' in
  ok)
    printf '[other]\ntype = s3\nclient_id = keep-me\n\n[gdrive]\ntype = drive\nscope = drive\nclient_id = \nclient_secret = \ntoken = {{"access_token":"t","refresh_token":"r"}}\nteam_drive = \n' > "$conf"
    chmod 600 "$conf" ;;
  no-token)
    printf '[gdrive]\ntype = drive\nscope = drive\n' > "$conf" ;;
  fail)
    printf '[gdrive]\ntype = drive\n' > "$conf"
    echo "oauth error: invalid_client (secret was $RCLONE_DRIVE_CLIENT_SECRET)" >&2
    exit 1 ;;
  hang)
    printf '[gdrive]\ntype = drive\nscope = drive\n' > "$conf"
    exec sleep 60 ;;
esac
"#,
            dir = dir.display(),
        );
        let bin = dir.join("rclone");
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        wait_until_executable(&bin);
        Fake { dir }
    }

    fn program(&self) -> PathBuf {
        self.dir.join("rclone")
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    fn conf(&self) -> PathBuf {
        self.dir.join("account").join("rclone.conf")
    }

    fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.join("account"))
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n != "rclone.conf")
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn run(&self, client: Option<&DriveOauthClient>, wait: Duration) -> Result<(), String> {
        run_rclone_drive_setup(self.program().as_os_str(), &self.conf(), client, wait).await
    }
}

/// A script that was just written cannot be executed while any process still holds it open for
/// writing (`ETXTBSY`). The suite spawns subprocesses from many threads, and a child forked by
/// another test between this file's `open` and `close` keeps that descriptor until its own
/// `exec`. Once one run gets through, no writer is left and none can appear.
fn wait_until_executable(bin: &Path) {
    const ETXTBSY: i32 = 26;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match std::process::Command::new(bin).arg("--fake-probe").status() {
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => {
                assert!(other.expect("fake rclone must start").success());
                return;
            }
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn own_client() -> DriveOauthClient {
    DriveOauthClient {
        id: CLIENT_ID.into(),
        secret: Some(CLIENT_SECRET.into()),
    }
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn own_client_reaches_rclone_by_environment_and_ends_up_in_the_config() {
    let fake = Fake::new("ok");
    fake.run(Some(&own_client()), Duration::from_secs(20))
        .await
        .unwrap();

    // Never on the command line (readable by every local user through the process list).
    let argv = fake.read("argv.txt");
    assert!(!argv.contains(CLIENT_SECRET) && !argv.contains(CLIENT_ID), "{argv}");
    assert!(argv.starts_with("config\ncreate\ngdrive\ndrive\nscope=drive\n--config\n"), "{argv}");
    assert_eq!(
        fake.read("env.txt"),
        format!("id={CLIENT_ID}\nsecret={CLIENT_SECRET}\n")
    );

    // The saved login carries the client, so the token can be refreshed (also on the VM).
    let conf = std::fs::read_to_string(fake.conf()).unwrap();
    assert_eq!(rclone_conf_client_id(&conf).as_deref(), Some(CLIENT_ID));
    assert!(rclone_conf_has_token(&conf));
    assert_eq!(conf.matches("client_secret = ").count(), 1, "{conf}");
    assert!(conf.contains(&format!("client_secret = {CLIENT_SECRET}\n")), "{conf}");
    assert_eq!(conf.matches(&format!("client_id = {CLIENT_ID}\n")).count(), 1, "{conf}");
    // Other remotes and the rest of the section are untouched.
    assert!(conf.contains("[other]\ntype = s3\nclient_id = keep-me\n"), "{conf}");
    assert!(conf.contains("scope = drive\n") && conf.contains("team_drive = \n"), "{conf}");
    assert_eq!(mode_of(&fake.conf()), 0o600);
    assert!(fake.leftovers().is_empty(), "{:?}", fake.leftovers());
}

#[tokio::test]
async fn without_an_own_client_nothing_changes() {
    // The test process must not have a client of its own in the environment.
    assert!(std::env::var_os("RCLONE_DRIVE_CLIENT_ID").is_none());
    let fake = Fake::new("ok");
    fake.run(None, Duration::from_secs(20)).await.unwrap();
    assert_eq!(fake.read("env.txt"), "id=<unset>\nsecret=<unset>\n");
    let conf = std::fs::read_to_string(fake.conf()).unwrap();
    // Exactly what rclone wrote: its shared client (empty id), token included.
    assert_eq!(rclone_conf_client_id(&conf), None);
    assert!(conf.contains("client_id = \nclient_secret = \ntoken = "), "{conf}");
    assert_eq!(mode_of(&fake.conf()), 0o600);

    // An id without a secret is passed on as it is; a stale secret is not inherited.
    let fake = Fake::new("ok");
    let id_only = DriveOauthClient {
        id: CLIENT_ID.into(),
        secret: None,
    };
    fake.run(Some(&id_only), Duration::from_secs(20)).await.unwrap();
    assert_eq!(fake.read("env.txt"), format!("id={CLIENT_ID}\nsecret=<unset>\n"));
    let conf = std::fs::read_to_string(fake.conf()).unwrap();
    assert!(!conf.contains("client_secret"), "{conf}");
}

#[tokio::test]
async fn a_failed_or_unfinished_login_keeps_the_previous_one_and_never_shows_the_secret() {
    let previous = "[gdrive]\ntype = drive\ntoken = {\"access_token\":\"old\"}\n";
    for mode in ["fail", "no-token"] {
        let fake = Fake::new(mode);
        std::fs::create_dir_all(fake.conf().parent().unwrap()).unwrap();
        std::fs::write(fake.conf(), previous).unwrap();
        let err = fake
            .run(Some(&own_client()), Duration::from_secs(20))
            .await
            .unwrap_err();
        assert!(err.starts_with("rclone Google Drive setup failed: "), "{mode}: {err}");
        assert!(!err.contains(CLIENT_SECRET), "{mode}: {err}");
        if mode == "fail" {
            assert!(err.contains("invalid_client") && err.contains("<REDACTED_CLIENT_SECRET>"), "{err}");
        } else {
            assert!(err.contains("no Drive token"), "{err}");
        }
        assert_eq!(std::fs::read_to_string(fake.conf()).unwrap(), previous, "{mode}");
        assert!(fake.leftovers().is_empty(), "{mode}: {:?}", fake.leftovers());
    }

    // First login that never finishes: no token-less config is left to count as "connected".
    let fake = Fake::new("no-token");
    assert!(fake.run(None, Duration::from_secs(20)).await.is_err());
    assert!(!fake.conf().exists());
    assert!(fake.leftovers().is_empty());
}

#[tokio::test]
async fn a_login_that_times_out_stops_rclone_and_leaves_nothing_behind() {
    let fake = Fake::new("hang");
    let started = std::time::Instant::now();
    let err = fake
        .run(Some(&own_client()), Duration::from_millis(700))
        .await
        .unwrap_err();
    assert!(err.contains("Timed out waiting for rclone browser authorization"), "{err}");
    // The fake sleeps 60 s: returning well before that proves the wait was cut short. The bound
    // is generous because the suite runs hundreds of subprocess tests in parallel.
    assert!(started.elapsed() < Duration::from_secs(30), "took {:?}", started.elapsed());
    assert!(!fake.conf().exists());
    assert!(fake.leftovers().is_empty(), "{:?}", fake.leftovers());
    // rclone would keep its local callback port; it must be gone.
    let pid: i32 = fake.read("pid").trim().parse().unwrap();
    let mut gone = false;
    for _ in 0..100 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.is_empty() || stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z') {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the abandoned rclone (pid {pid}) is still running");
}

#[test]
fn client_comes_from_config_and_its_debug_output_hides_the_secret() {
    let mut cfg = AppConfig::default();
    assert_eq!(DriveOauthClient::from_config(&cfg), None, "default: rclone's shared client");
    cfg.drive_client_secret = Some("orphan-secret-value".into());
    assert_eq!(DriveOauthClient::from_config(&cfg), None, "a secret alone is not a client");
    cfg.drive_client_id = Some(format!("  {CLIENT_ID}  "));
    cfg.drive_client_secret = Some(format!(" {CLIENT_SECRET}\n"));
    let client = DriveOauthClient::from_config(&cfg).unwrap();
    assert_eq!(client, own_client());
    let dbg = format!("{client:?}");
    assert!(dbg.contains(CLIENT_ID) && !dbg.contains(CLIENT_SECRET), "{dbg}");

    // normalize() trims and turns blanks into "not set".
    cfg.normalize();
    assert_eq!(cfg.drive_client_id.as_deref(), Some(CLIENT_ID));
    assert_eq!(cfg.drive_client_secret.as_deref(), Some(CLIENT_SECRET));
    cfg.drive_client_id = Some("   ".into());
    cfg.drive_client_secret = Some(String::new());
    cfg.normalize();
    assert_eq!((cfg.drive_client_id, cfg.drive_client_secret), (None, None));

    // A config written before these fields existed loads with the default (shared client).
    let old: AppConfig = serde_json::from_str(r#"{"api_port": 8765}"#).unwrap();
    assert_eq!((old.drive_client_id, old.drive_client_secret), (None, None));
}

#[test]
fn config_helpers_read_only_the_drive_remote() {
    let conf = "[s3]\ntype = s3\nclient_id = not-this\ntoken = nope\n\n[gdrive]\ntype = drive\n";
    assert_eq!(rclone_conf_client_id(conf), None);
    assert!(!rclone_conf_has_token(conf));
    let conf = "[gdrive]\ntype = drive\nclient_id = abc\ntoken = {\"a\":1}\n[z]\nclient_id = zzz\n";
    assert_eq!(rclone_conf_client_id(conf).as_deref(), Some("abc"));
    assert!(rclone_conf_has_token(conf));
    // Rewriting is idempotent and replaces an older client.
    let once = rclone_conf_with_client(conf, &own_client());
    assert_eq!(rclone_conf_with_client(&once, &own_client()), once);
    assert_eq!(rclone_conf_client_id(&once).as_deref(), Some(CLIENT_ID));
    assert!(once.contains("[z]\nclient_id = zzz\n") && !once.contains("client_id = abc"), "{once}");
}

#[tokio::test]
async fn drive_state_says_when_the_saved_login_uses_another_client() {
    let root = std::env::temp_dir().join(format!("cd-drive-client-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let state = AppState::new_with_accounts(
        AppConfig::default(),
        crate::accounts::AccountsStore::load_from_dir(root.clone()),
    );
    let conf = state.active_rclone_config_path().await;
    assert!(conf.starts_with(&root), "must not touch the real config dir");

    // No saved login: nothing to redo.
    let st = state.get_drive_state().await;
    assert!(!st.drive_persistent_configured && !st.drive_client_reauth_needed);

    // Saved with rclone's shared client, nothing configured: fine.
    std::fs::write(&conf, "[gdrive]\ntype = drive\nclient_id = \ntoken = {}\n").unwrap();
    let st = state.get_drive_state().await;
    assert!(st.drive_persistent_configured && !st.drive_client_reauth_needed);

    // The user now sets an own client: the saved login still belongs to the shared one.
    state.config.write().await.drive_client_id = Some(CLIENT_ID.into());
    assert!(state.get_drive_state().await.drive_client_reauth_needed);
    let snap = state.dashboard_snapshot().await;
    assert!(snap.drive_client_reauth_needed && snap.drive_persistent_configured);

    // After a new login with that client the flag clears ...
    std::fs::write(&conf, format!("[gdrive]\ntype = drive\nclient_id = {CLIENT_ID}\ntoken = {{}}\n")).unwrap();
    assert!(!state.get_drive_state().await.drive_client_reauth_needed);
    // ... and comes back when the configured client is removed again.
    state.config.write().await.drive_client_id = None;
    assert!(state.set_drive_state(DriveStatus::Configured, None, None, None).await.drive_client_reauth_needed);

    let _ = std::fs::remove_dir_all(&root);
}
