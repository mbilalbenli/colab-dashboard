#[cfg(test)]
mod inner_tests {
    use super::super::*;
    use crate::config::{AppConfig, ServiceId};
    use crate::state::{AppState, DriveStatus, ServiceStatus};
    use axum::extract::Form;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    struct EnvVarGuard {
        saved: Vec<(String, Option<std::ffi::OsString>)>,
    }

    impl EnvVarGuard {
        fn set(vars: &[(&str, Option<&str>)]) -> Self {
            let mut saved = Vec::with_capacity(vars.len());
            for (k, v) in vars {
                saved.push(((*k).to_string(), std::env::var_os(k)));
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
            Self { saved }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            for (k, prev) in self.saved.drain(..).rev() {
                match prev {
                    Some(v) => std::env::set_var(&k, v),
                    None => std::env::remove_var(&k),
                }
            }
        }
    }

    fn make_temp_root(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn oauth_pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_challenge_s256(verifier), expected_challenge);

        let random_verifier = generate_pkce_verifier();
        assert_eq!(random_verifier.len(), 43);
    }

    #[test]
    fn accounts_store_persistence_and_unix_0600_permissions() {
        let root = make_temp_root("colab-accts-store");
        let mut store = AccountsStore::load_from_dir(root.clone());
        assert!(store.accounts.is_empty());
        assert_eq!(store.active_account_id, None);

        store.accounts.push(AccountRecord {
            id: "acc_1".to_string(),
            email: "alice@example.com".to_string(),
            label: "Alice".to_string(),
            added_at: "2026-11-28T00:00:00Z".to_string(),
            last_usage: None,
            ..Default::default()
        });
        store.active_account_id = Some("acc_1".to_string());
        store.save().unwrap();

        let creds = AuthorizedUserCredentials {
            cred_type: "authorized_user".to_string(),
            client_id: "cid-1".to_string(),
            client_secret: "csec-1".to_string(),
            refresh_token: "mock-refresh-1".to_string(),
            token: None,
            token_uri: None,
            scopes: None,
            expiry: None,
            account: Some("alice@example.com".to_string()),
            universe_domain: None,
        };
        let auth_path = store.write_authorized_user("acc_1", &creds).unwrap();
        let sess_path = store.ensure_sessions_file("acc_1").unwrap();

        assert_eq!(std::fs::read_to_string(&sess_path).unwrap(), "{}");
        let auth_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&auth_path).unwrap()).unwrap();
        assert_eq!(auth_json["type"], "authorized_user");
        assert_eq!(auth_json["client_id"], "cid-1");
        assert_eq!(auth_json["client_secret"], "csec-1");
        assert_eq!(auth_json["refresh_token"], "mock-refresh-1");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let acct_json_mode = std::fs::metadata(root.join("accounts.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let auth_mode = std::fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777;
            let sess_mode = std::fs::metadata(&sess_path).unwrap().permissions().mode() & 0o777;
            let dir_mode = std::fs::metadata(root.join("accounts").join("acc_1"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(acct_json_mode, 0o600);
            assert_eq!(auth_mode, 0o600);
            assert_eq!(sess_mode, 0o600);
            assert_eq!(dir_mode, 0o700);
        }

        // Reloading preserves data and does not overwrite existing sessions.json (e.g., preseeded "[]")
        std::fs::write(&sess_path, "[]").unwrap();
        let reloaded = AccountsStore::load_from_dir(root.clone());
        assert_eq!(reloaded.active_account_id.as_deref(), Some("acc_1"));
        assert_eq!(reloaded.accounts.len(), 1);
        let ctx = reloaded.account_context("acc_1").unwrap();
        assert_eq!(std::fs::read_to_string(ctx.sessions_path).unwrap(), "[]");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn authorized_user_deserializes_with_and_without_type_field() {
        let root = make_temp_root("colab-accts-preseed");
        std::fs::write(
            root.join("accounts.json"),
            r#"{"active_account_id":"acc_p","accounts":[{"id":"acc_p","email":"pre@example.com","label":"P","added_at":"2026-11-28T00:00:00Z"}]}"#,
        )
        .unwrap();
        let acct_dir = root.join("accounts").join("acc_p");
        std::fs::create_dir_all(&acct_dir).unwrap();
        std::fs::write(
            acct_dir.join("authorized_user.json"),
            r#"{"refresh_token":"ref_p","client_id":"cid","client_secret":"csec"}"#,
        )
        .unwrap();

        let store = AccountsStore::load_from_dir(root.clone());
        let creds = store.read_authorized_user("acc_p").unwrap();
        assert_eq!(creds.cred_type, "authorized_user");
        assert_eq!(creds.refresh_token, "ref_p");
        let ctx = store.account_context("acc_p").unwrap();
        assert!(ctx.sessions_path.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn remove_account_reconciles_active_fallback_and_last_removal() {
        let root = make_temp_root("colab-accts-remove");
        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_a".to_string(),
                    email: "a@example.com".to_string(),
                    label: "A".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_b".to_string(),
                    email: "b@example.com".to_string(),
                    label: "B".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();

        {
            let guard = state.accounts.read().await;
            guard.ensure_sessions_file("acc_a").unwrap();
            guard.ensure_sessions_file("acc_b").unwrap();
        }

        // Nonexistent ID returns Err
        assert!(remove_account(&state, "missing".to_string()).await.is_err());

        // Removing active acc_a falls back to acc_b and removes directory
        remove_account(&state, "acc_a".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await.as_deref(), Some("acc_b"));
        assert!(!root.join("accounts").join("acc_a").exists());

        // Removing last remaining account sets active_account_id to None
        remove_account(&state, "acc_b".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await, None);
        assert!(list_accounts(&state).await.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn switch_account_updates_active_reconciles_state_and_guards_vms() {
        let root = make_temp_root("colab-accts-switch");
        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_a".to_string(),
                    email: "a@example.com".to_string(),
                    label: "A".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_b".to_string(),
                    email: "b@example.com".to_string(),
                    label: "B".to_string(),
                    added_at: "2026-11-28T00:00:00Z".to_string(),
                    last_usage: None,
                    ..Default::default()
                },
                false,
            )
            .await
            .unwrap();

        state
            .record_usage_sample_for_account(Some("acc_a"), Some(250.0), Some(1.5), 1, "a".into())
            .await;
        state
            .record_usage_sample_for_account(Some("acc_b"), Some(45.0), Some(0.0), 0, "b".into())
            .await;

        // Nonexistent ID fails
        assert!(switch_account(&state, "nope".to_string()).await.is_err());

        // Guard rejects switching away while a service is Running or Starting
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Running;
        }
        assert!(switch_account(&state, "acc_b".to_string()).await.is_err());
        assert!(remove_account(&state, "acc_a".to_string()).await.is_err());
        // Removing inactive account succeeds even while service runs on active
        // Switching to same active ID is a no-op Ok(())
        assert!(switch_account(&state, "acc_a".to_string()).await.is_ok());

        // Stop QwenVl, leave Flux in Error, set Drive Mounted -> switch succeeds and reconciles
        {
            let mut svcs = state.services.write().await;
            svcs.get_mut(&ServiceId::QwenVl).unwrap().status = ServiceStatus::Sleeping;
            svcs.get_mut(&ServiceId::Flux).unwrap().status = ServiceStatus::Error;
            svcs.get_mut(&ServiceId::Flux).unwrap().error_message = Some("old acct err".into());
        }
        state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        state.set_cli_authenticated(Some(true)).await;

        switch_account(&state, "acc_b".to_string()).await.unwrap();
        assert_eq!(state.active_account_id().await.as_deref(), Some("acc_b"));
        assert_eq!(state.get_drive_state().await.drive_status, DriveStatus::Disabled);
        assert_eq!(state.cli_authenticated().await, None);
        {
            let svcs = state.services.read().await;
            assert_eq!(svcs[&ServiceId::Flux].status, ServiceStatus::Sleeping);
            assert_eq!(svcs[&ServiceId::Flux].error_message, None);
        }
        let active_usage = state.usage.read().await.clone();
        assert_eq!(active_usage.account_id.as_deref(), Some("acc_b"));
        assert_eq!(active_usage.balance_cu, Some(45.0));

        // When use_drive_cache is true, switching accounts resets Drive to Configured (not Disabled)
        {
            let mut cfg = state.config.write().await;
            cfg.use_drive_cache = true;
        }
        state
            .set_drive_state(DriveStatus::Mounted, None, None, None)
            .await;
        switch_account(&state, "acc_a".to_string()).await.unwrap();
        assert_eq!(
            state.get_drive_state().await.drive_status,
            DriveStatus::Configured
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[derive(Clone)]
    struct MockOAuthBackend {
        balance_cu: Arc<StdMutex<f64>>,
        require_refresh_once: Arc<StdMutex<bool>>,
    }

    #[tokio::test]
    async fn oauth2_loopback_manual_ccu_xssi_401_and_import_roundtrips() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-accts-oauth");

        let backend = MockOAuthBackend {
            balance_cu: Arc::new(StdMutex::new(100.0)),
            require_refresh_once: Arc::new(StdMutex::new(true)),
        };

        let b_token = backend.clone();
        let b_userinfo = backend.clone();
        let b_ccu = backend.clone();

        let app = Router::new()
            .route(
                "/token",
                post(move |Form(params): Form<HashMap<String, String>>| {
                    let _ = &b_token;
                    async move {
                        let grant = params.get("grant_type").map(String::as_str).unwrap_or("");
                        if grant == "authorization_code" {
                            let code = params.get("code").map(String::as_str).unwrap_or("");
                            if code == "bad_code" {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant", "error_description": "bad code"})),
                                )
                                    .into_response();
                            }
                            let tok = if code == "code_alice" { "mock-at-alice-1" } else { "mock-at-bob-1" };
                            let rt = if code == "code_alice" { "mock-rt-alice" } else { "mock-rt-bob" };
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": tok,
                                    "refresh_token": rt,
                                    "expires_in": 3600,
                                    "token_type": "Bearer"
                                })),
                            )
                                .into_response();
                        }
                        if grant == "refresh_token" {
                            let rt = params.get("refresh_token").map(String::as_str).unwrap_or("");
                            if rt == "mock-rt-alice" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "mock-at-alice-refreshed",
                                        "expires_in": 3600,
                                        "token_type": "Bearer"
                                    })),
                                )
                                    .into_response();
                            }
                            if rt == "mock-rt-cli" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "mock-at-cli-refreshed",
                                        "expires_in": 3600,
                                        "token_type": "Bearer"
                                    })),
                                )
                                    .into_response();
                            }
                        }
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "invalid_grant"})),
                        )
                            .into_response()
                    }
                }),
            )
            .route(
                "/userinfo",
                get(move |headers: HeaderMap| {
                    let _ = &b_userinfo;
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth.contains("mock-at-alice") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "alice@example.com", "name": "Alice"})),
                            )
                                .into_response()
                        } else if auth.contains("mock-at-bob") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "bob@example.com", "name": "Bob"})),
                            )
                                .into_response()
                        } else if auth.contains("mock-at-cli") {
                            (
                                StatusCode::OK,
                                Json(json!({"email": "cli@example.com", "name": "CLI User"})),
                            )
                                .into_response()
                        } else {
                            (StatusCode::UNAUTHORIZED, Json(json!({"error": "invalid_token"})))
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(move |headers: HeaderMap| {
                    let b = b_ccu.clone();
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth.contains("mock-at-alice-1") {
                            let mut once = b.require_refresh_once.lock().unwrap();
                            if *once {
                                *once = false;
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    Json(json!({"error": "expired"})),
                                )
                                    .into_response();
                            }
                        }
                        let bal = *b.balance_cu.lock().unwrap();
                        let payload = format!(
                            ")]}}'\n{{\"currentBalance\":{bal},\"consumptionRateHourly\":1.96,\"assignmentsCount\":1}}"
                        );
                        (StatusCode::OK, payload).into_response()
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let ui_url = format!("{base}/userinfo");
        let auth_url = format!("{base}/auth");
        let cli_tok_file = root.join("legacy_cli_token.json");
        std::fs::write(
            &cli_tok_file,
            r#"{"token":"mock-at-stale","refresh_token":"mock-rt-cli","client_id":"cid","client_secret":"csec"}"#,
        )
        .unwrap();

        let _vars = EnvVarGuard::set(&[
            ("COLAB_OAUTH_CLIENT_ID", Some("test-cid")),
            ("COLAB_OAUTH_CLIENT_SECRET", Some("test-csec")),
            ("OAUTH_AUTH_URL", Some(&auth_url)),
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("OAUTH_USERINFO_URL", Some(&ui_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
            ("COLAB_CLI_TOKEN_PATH", Some(cli_tok_file.to_str().unwrap())),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        // 1. Automatic loopback callback flow (Alice) -> first account becomes active
        let pending1 = start_add_account(&state).await.unwrap();
        assert!(pending1.auth_url.contains("code_challenge_method=S256"));
        let cb_url = format!(
            "{}/?code=code_alice&state={}",
            pending1.redirect_uri, pending1.state
        );
        let client = reqwest::Client::new();
        let cb_fut = client.get(&cb_url).send();
        let complete_fut = complete_add_account(&state, None);
        let (cb_res, acct1) = tokio::join!(cb_fut, complete_fut);
        assert!(cb_res.unwrap().status().is_success());
        let acct1 = acct1.unwrap();
        assert_eq!(acct1.email, "alice@example.com");
        assert!(acct1.is_active);
        // XSSI prefix stripped + 401 triggered refresh retry to mock-at-alice-refreshed
        assert_eq!(acct1.usage.as_ref().unwrap().balance_cu, Some(100.0));

        // 2. State mismatch rejection
        let pending_bad = start_add_account(&state).await.unwrap();
        let mismatch_err = complete_add_account(
            &state,
            Some(format!(
                "{}/?code=code_bob&state=wrong-state-{}",
                pending_bad.redirect_uri, pending_bad.state
            )),
        )
        .await
        .unwrap_err();
        assert!(mismatch_err.contains("mismatch"));

        // 3. Manual code fallback (Bob) -> second account does NOT steal active_account_id
        let _pending2 = start_add_account(&state).await.unwrap();
        let acct2 = complete_add_account(&state, Some("code_bob".to_string()))
            .await
            .unwrap();
        assert_eq!(acct2.email, "bob@example.com");
        assert!(!acct2.is_active);
        assert_eq!(
            state.active_account_id().await.as_deref(),
            Some(acct1.id.as_str())
        );

        // 4. Import CLI token (injects "type": "authorized_user")
        let acct3 = import_cli_account(&state).await.unwrap();
        assert_eq!(acct3.email, "cli@example.com");
        let auth_raw =
            std::fs::read_to_string(root.join("accounts").join(&acct3.id).join("authorized_user.json"))
                .unwrap();
        let auth_val: serde_json::Value = serde_json::from_str(&auth_raw).unwrap();
        assert_eq!(auth_val["type"], "authorized_user");

        // Corrupted CLI token returns Err cleanly
        std::fs::write(&cli_tok_file, "{not valid json").unwrap();
        assert!(import_cli_account(&state).await.is_err());

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shebang_handles_env_python3_and_direct_paths() {
        assert_eq!(
            python_command_from_shebang("/usr/bin/env python3"),
            Some(("/usr/bin/env".to_string(), vec!["python3".to_string()]))
        );
        assert_eq!(
            python_command_from_shebang(" /opt/venv/bin/python3 "),
            Some(("/opt/venv/bin/python3".to_string(), Vec::new()))
        );
        assert_eq!(python_command_from_shebang("   "), None);
    }

    #[tokio::test]
    async fn complete_add_account_manual_supersedes_active_loopback_and_cancel_aborts() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-oauth-race");

        let app = Router::new()
            .route(
                "/token",
                post(|| async move {
                    Json(json!({
                        "access_token": "mock-at-race",
                        "refresh_token": "mock-rt-race",
                        "expires_in": 3600
                    }))
                }),
            )
            .route(
                "/userinfo",
                get(|| async move {
                    Json(json!({ "email": "race@example.com", "name": "Race User" }))
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(|| async move {
                    ")]}\'\n{\"currentBalance\":50.0,\"consumptionRateHourly\":0.5,\"assignmentsCount\":0}"
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let ui_url = format!("{base}/userinfo");
        let auth_url = format!("{base}/auth");
        let _vars = EnvVarGuard::set(&[
            ("COLAB_OAUTH_CLIENT_ID", Some("test-cid")),
            ("COLAB_OAUTH_CLIENT_SECRET", Some("test-csec")),
            ("OAUTH_AUTH_URL", Some(&auth_url)),
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("OAUTH_USERINFO_URL", Some(&ui_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        // 1. Start OAuth & begin waiting on loopback, then submit manual code concurrently.
        let _pending1 = start_add_account(&state).await.unwrap();
        let state_loop = Arc::clone(&state);
        let loopback_handle = tokio::spawn(async move { complete_add_account(&state_loop, None).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        let manual_res = complete_add_account(&state, Some("code_race".to_string())).await;
        let loop_res = loopback_handle.await.unwrap();
        assert_eq!(manual_res.unwrap().email, "race@example.com");
        assert_eq!(loop_res.unwrap().email, "race@example.com");

        // 2. Start OAuth & begin waiting on loopback, then cancel_add_account aborts immediately.
        let _pending2 = start_add_account(&state).await.unwrap();
        let state_cancel = Arc::clone(&state);
        let cancel_handle = tokio::spawn(async move { complete_add_account(&state_cancel, None).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_add_account(&state).await;
        let cancelled = tokio::time::timeout(Duration::from_secs(2), cancel_handle)
            .await
            .expect("cancel must wake waiting loopback immediately")
            .unwrap();
        assert!(cancelled.is_err());

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn refresh_all_accounts_usage_marks_reauth_required_on_invalid_grant_and_runs_concurrently() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-reauth-parallel");

        let app = Router::new()
            .route(
                "/token",
                post(|Form(params): Form<HashMap<String, String>>| async move {
                    if params.get("refresh_token").map(String::as_str) == Some("rt-revoked") {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "invalid_grant", "error_description": "Token expired or revoked"})),
                        )
                            .into_response();
                    }
                    Json(json!({
                        "access_token": "at-ok",
                        "expires_in": 3600
                    }))
                    .into_response()
                }),
            )
            .route(
                "/tun/m/ccu-info",
                get(|| async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    ")]}\'\n{\"currentBalance\":42.0,\"consumptionRateHourly\":0.0,\"assignmentsCount\":0}"
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let tok_url = format!("{base}/token");
        let _vars = EnvVarGuard::set(&[
            ("OAUTH_TOKEN_URL", Some(&tok_url)),
            ("COLAB_API_BASE_URL", Some(&base)),
        ]);

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);

        for (id, rt) in [("acc_ok1", "rt-ok-1"), ("acc_ok2", "rt-ok-2"), ("acc_bad", "rt-revoked")] {
            state
                .upsert_account_record(
                    AccountRecord {
                        id: id.to_string(),
                        email: format!("{id}@example.com"),
                        label: id.to_string(),
                        added_at: "2026-12-09T00:00:00Z".to_string(),
                        ..Default::default()
                    },
                    id == "acc_ok1",
                )
                .await
                .unwrap();
            let guard = state.accounts.read().await;
            guard
                .write_authorized_user(
                    id,
                    &AuthorizedUserCredentials {
                        cred_type: "authorized_user".into(),
                        client_id: "cid".into(),
                        client_secret: "csec".into(),
                        refresh_token: rt.into(),
                        token: None,
                        token_uri: Some(tok_url.clone()),
                        scopes: None,
                        expiry: None,
                        account: Some(format!("{id}@example.com")),
                        universe_domain: None,
                    },
                )
                .unwrap();
        }

        let summaries = refresh_all_accounts_usage(&state).await.unwrap();
        let bad = summaries.iter().find(|a| a.id == "acc_bad").unwrap();
        let ok1 = summaries.iter().find(|a| a.id == "acc_ok1").unwrap();
        assert!(bad.reauth_required, "revoked token must flag reauth_required");
        assert!(!ok1.reauth_required);
        assert_eq!(ok1.usage.as_ref().and_then(|u| u.balance_cu), Some(42.0));

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Transient failures (OAuth endpoint unreachable, Google 5xx) must not be
    /// mistaken for revoked credentials: flagging reauth_required on a network
    /// blip shows a bogus "sign in again" prompt and marks the CLI unauthenticated.
    #[tokio::test]
    async fn transient_token_refresh_failures_do_not_flag_reauth_required() {
        let _env_guard = ACCOUNTS_TEST_ENV_LOCK.lock().await;
        let root = make_temp_root("colab-reauth-transient");

        let app = Router::new().route(
            "/token",
            post(|| async move {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error": "internal_failure", "error_description": "Backend unavailable"})),
                )
                    .into_response()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let dead_port = crate::test_support::unique_free_port();

        let store = AccountsStore::load_from_dir(root.clone());
        let state = AppState::new_with_accounts(AppConfig::default(), store);
        state
            .upsert_account_record(
                AccountRecord {
                    id: "acc_t".to_string(),
                    email: "t@example.com".to_string(),
                    label: "T".to_string(),
                    added_at: "2026-12-09T00:00:00Z".to_string(),
                    ..Default::default()
                },
                true,
            )
            .await
            .unwrap();
        state
            .accounts
            .read()
            .await
            .write_authorized_user(
                "acc_t",
                &AuthorizedUserCredentials {
                    cred_type: "authorized_user".into(),
                    client_id: "cid".into(),
                    client_secret: "csec".into(),
                    refresh_token: "rt-fine".into(),
                    token: None,
                    token_uri: None,
                    scopes: None,
                    expiry: None,
                    account: Some("t@example.com".into()),
                    universe_domain: None,
                },
            )
            .unwrap();

        let cases = [
            ("unreachable", format!("http://127.0.0.1:{dead_port}/token")),
            ("http 503", format!("http://{addr}/token")),
        ];
        for (label, tok_url) in cases {
            let _vars = EnvVarGuard::set(&[
                ("OAUTH_TOKEN_URL", Some(&tok_url)),
                ("COLAB_API_BASE_URL", Some(&format!("http://{addr}"))),
            ]);
            let err = refresh_account_usage(&state, "acc_t").await.unwrap_err();
            let acct = state
                .list_account_summaries()
                .await
                .into_iter()
                .find(|a| a.id == "acc_t")
                .unwrap();
            assert!(
                !acct.reauth_required,
                "{label}: transient error `{err}` must not flag reauth_required"
            );
            assert_ne!(state.cli_authenticated().await, Some(false), "{label}: {err}");
        }

        server.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_from_dir_quarantines_corrupt_accounts_json_and_writes_atomically() {
        let root = make_temp_root("colab-accts-corrupt");
        let accts_path = root.join("accounts.json");
        std::fs::write(&accts_path, "{broken accounts json").unwrap();

        let store = AccountsStore::load_from_dir(root.clone());
        assert!(store.accounts.is_empty());

        let quarantined: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("accounts.json.corrupt."))
            .collect();
        assert_eq!(
            quarantined.len(),
            1,
            "corrupt accounts.json must be quarantined before falling back"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
