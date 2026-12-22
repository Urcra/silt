//! Accounts, sign-in and the org (ADR 0013, ADR 0172) over real HTTP, with a stand-in
//! OIDC provider and GitHub served by the test.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use reqwest::StatusCode;
use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use serde_json::{Value, json};
use sha2::Digest;
use silt_crdt::{InodeKind, Parent};
use silt_log::{Author, Content, Family, Op};
use silt_proto::{
    DevicePollReply, DevicePollRequest, DeviceStartReply, DeviceStartRequest, Listing, LoginReply, OrgChange, OrgInfo, OrgPeople,
    OrgRole, OrgSync, PROTOCOL, PROTOCOL_HEADER, PasswordLoginRequest, PeopleChange, PeopleReply, PublishRequest, Published,
    PushRequest, SyncLowering, ThreadInfo, Visibility, VisibilityRequest,
};
use silt_server::config::{Oidc, SignupPolicy, Tailscale};
use silt_server::{Admin, Config, Server};
use silt_types::{ActorId, FamilyId, ThreadId};

async fn start(data: &Path, config: impl FnOnce(&str) -> Config) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let mut config = config(&base);
    config.public_url = Some(base.clone());
    let server = Server::open_with(data, config).await.expect("opens");
    tokio::spawn(server.serve(listener));
    base
}

fn browser() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().expect("client")
}

fn api(http: &reqwest::Client, method: reqwest::Method, url: String) -> reqwest::RequestBuilder {
    http.request(method, url).header(PROTOCOL_HEADER, PROTOCOL.to_string())
}

fn session_cookie(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with("silt_session=") && !value.starts_with("silt_session=;"))
        .map(|value| value.split(';').next().expect("pair").to_owned())
}

async fn password_login(base: &str, user: &str, password: &str) -> reqwest::Response {
    api(&browser(), reqwest::Method::POST, format!("{base}/v1/login/password"))
        .json(&PasswordLoginRequest { user: user.into(), password: password.into(), name: "laptop".into() })
        .send()
        .await
        .expect("sends")
}

async fn token(base: &str, user: &str, password: &str) -> String {
    let reply: LoginReply = password_login(base, user, password).await.json().await.expect("login");
    reply.token
}

#[tokio::test]
async fn passwords_sign_devices_in_and_out() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    admin.add_user("alice", Some("correct horse battery"), false).await.expect("adds");
    assert!(admin.add_user("alice", None, false).await.is_err(), "names are unique");
    assert!(admin.add_user("bob", Some("short"), false).await.is_err(), "passwords have a minimum length");
    let base = start(data.path(), |_| Config::default()).await;

    assert_eq!(password_login(&base, "alice", "wrong horse battery").await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(password_login(&base, "nobody", "correct horse battery").await.status(), StatusCode::UNAUTHORIZED);
    let reply: LoginReply = password_login(&base, "alice", "correct horse battery").await.json().await.expect("login");
    assert_eq!(reply.user, "alice");
    let http = browser();
    let listing =
        api(&http, reqwest::Method::GET, format!("{base}/v1/listing")).bearer_auth(&reply.token).send().await.expect("sends");
    assert_eq!(listing.status(), StatusCode::OK);
    let out =
        api(&http, reqwest::Method::DELETE, format!("{base}/v1/device")).bearer_auth(&reply.token).send().await.expect("sends");
    assert_eq!(out.status(), StatusCode::NO_CONTENT);
    let after =
        api(&http, reqwest::Method::GET, format!("{base}/v1/listing")).bearer_auth(&reply.token).send().await.expect("sends");
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED, "a signed-out device's token stops working");

    let closed = tempfile::tempdir().expect("temp dir");
    Admin::open(closed.path()).await.expect("opens").add_user("carol", Some("correct horse battery"), false).await.expect("adds");
    let base = start(closed.path(), |_| {
        let mut config = Config::default();
        config.auth.passwords = false;
        config
    })
    .await;
    assert_eq!(password_login(&base, "carol", "correct horse battery").await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_name_that_keeps_failing_has_to_wait() {
    let data = tempfile::tempdir().expect("temp dir");
    Admin::open(data.path()).await.expect("opens").add_user("alice", Some("correct horse battery"), false).await.expect("adds");
    let base = start(data.path(), |_| Config::default()).await;
    for _ in 0..10 {
        assert_eq!(password_login(&base, "alice", "a wrong guess").await.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(password_login(&base, "alice", "another guess").await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        password_login(&base, "alice", "correct horse battery").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "guessing right during the wait doesn't help"
    );
}

#[tokio::test]
async fn people_sign_devices_out_and_admins_disable_people() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    admin.add_user("alice", Some("correct horse battery"), false).await.expect("adds");
    let base = start(data.path(), |_| Config::default()).await;
    let http = browser();
    let status = |token: String| {
        let (http, base) = (http.clone(), base.clone());
        async move {
            api(&http, reqwest::Method::GET, format!("{base}/v1/listing"))
                .bearer_auth(token)
                .send()
                .await
                .expect("sends")
                .status()
        }
    };
    let home = |cookie: String| {
        let (http, base) = (http.clone(), base.clone());
        async move { http.get(format!("{base}/")).header(COOKIE, cookie).send().await.expect("sends") }
    };
    let (first, second) =
        (token(&base, "alice", "correct horse battery").await, token(&base, "alice", "correct horse battery").await);
    let (here, elsewhere) = (
        sign_in_page(&base, "alice", "correct horse battery").await,
        sign_in_page(&base, "alice", "correct horse battery").await,
    );

    let html = home(here.clone()).await.text().await.expect("html");
    let (_, rest) = html.split_once(r#"name="device" value=""#).expect("a device is listed");
    let device = rest.split('"').next().expect("an id");
    let revoked = http
        .post(format!("{base}/devices/revoke"))
        .header(COOKIE, &here)
        .form(&[("device", device)])
        .send()
        .await
        .expect("sends");
    assert_eq!(revoked.status(), StatusCode::SEE_OTHER);
    let mut statuses = [status(first.clone()).await, status(second.clone()).await];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::UNAUTHORIZED], "one device is signed out");
    let remaining = if status(first.clone()).await == StatusCode::OK { first } else { second };

    let foreign = http
        .post(format!("{base}/logout"))
        .header(COOKIE, &here)
        .header("origin", "https://evil.example")
        .send()
        .await
        .expect("sends");
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN, "other sites can't sign people out");
    let ended = http.post(format!("{base}/sessions/end-others")).header(COOKIE, &here).send().await.expect("sends");
    assert_eq!(ended.status(), StatusCode::SEE_OTHER);
    assert_eq!(home(here.clone()).await.status(), StatusCode::OK, "this browser stays signed in");
    assert_eq!(home(elsewhere).await.headers()[LOCATION], "/login", "other browsers are signed out");

    admin.set_disabled("alice", true).await.expect("disables");
    assert_eq!(status(remaining).await, StatusCode::UNAUTHORIZED);
    assert_eq!(home(here).await.headers()[LOCATION], "/login");
    assert_eq!(password_login(&base, "alice", "correct horse battery").await.status(), StatusCode::UNAUTHORIZED);
    admin.set_disabled("alice", false).await.expect("enables");
    assert_eq!(password_login(&base, "alice", "correct horse battery").await.status(), StatusCode::OK);
}

/// Signs in on the server's page and returns the session cookie.
async fn sign_in_page(base: &str, user: &str, password: &str) -> String {
    let response = browser()
        .post(format!("{base}/login"))
        .form(&[("user", user), ("password", password), ("next", "/")])
        .send()
        .await
        .expect("sends");
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    session_cookie(&response).expect("a session cookie")
}

#[tokio::test]
async fn the_hosted_app_signs_in_first_and_takes_changes_only_from_its_own_pages() {
    let data = tempfile::tempdir().expect("temp dir");
    Admin::open(data.path()).await.expect("opens").add_user("alice", Some("correct horse battery"), false).await.expect("adds");
    let base = start(data.path(), |_| Config::default()).await;
    let http = browser();

    let away = http.get(format!("{base}/app/t/abc")).send().await.expect("sends");
    assert_eq!(away.status(), StatusCode::SEE_OTHER);
    assert_eq!(away.headers()[LOCATION], "/login?next=%2Fapp%2Ft%2Fabc", "signing in comes first, then back to the page");
    let anonymous = http.get(format!("{base}/app/api/status")).send().await.expect("sends");
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let cookie = sign_in_page(&base, "alice", "correct horse battery").await;
    let status = http.get(format!("{base}/app/api/status")).header(COOKIE, &cookie).send().await.expect("sends");
    assert_eq!(status.status(), StatusCode::OK);
    let status: serde_json::Value = status.json().await.expect("json");
    assert_eq!(status["server"], base.as_str());

    // A change needs the header other sites can't send, from this origin.
    let post = |extra: Option<(&'static str, String)>| {
        let mut request = http.post(format!("{base}/app/api/status")).header(COOKIE, &cookie);
        if let Some((name, value)) = extra {
            request = request.header(name, value);
        }
        request.send()
    };
    assert_eq!(post(None).await.expect("sends").status(), StatusCode::FORBIDDEN);
    let elsewhere = http
        .post(format!("{base}/app/api/status"))
        .header(COOKIE, &cookie)
        .header("x-silt-request", "1")
        .header("origin", "https://evil.example")
        .send()
        .await
        .expect("sends");
    assert_eq!(elsewhere.status(), StatusCode::FORBIDDEN);
    let ours = post(Some(("x-silt-request", "1".to_owned()))).await.expect("sends");
    assert_eq!(ours.status(), StatusCode::METHOD_NOT_ALLOWED, "past the checks, to the route");
}

#[tokio::test]
async fn devices_sign_in_through_the_browser() {
    let data = tempfile::tempdir().expect("temp dir");
    Admin::open(data.path()).await.expect("opens").add_user("alice", Some("correct horse battery"), false).await.expect("adds");
    let base = start(data.path(), |_| Config::default()).await;
    let http = browser();
    let started: DeviceStartReply = api(&http, reqwest::Method::POST, format!("{base}/v1/device/start"))
        .json(&DeviceStartRequest { name: "home".into() })
        .send()
        .await
        .expect("sends")
        .json()
        .await
        .expect("start");
    assert!(started.verification_url.starts_with(&format!("{base}/device?code=")));
    let poll = || async {
        api(&http, reqwest::Method::POST, format!("{base}/v1/device/poll"))
            .json(&DevicePollRequest { device_code: started.device_code.clone() })
            .send()
            .await
            .expect("sends")
            .json::<DevicePollReply>()
            .await
            .expect("poll")
    };
    assert_eq!(poll().await, DevicePollReply::Pending);

    let page = http.get(&started.verification_url).send().await.expect("sends");
    assert_eq!(page.status(), StatusCode::SEE_OTHER, "signing in comes first");
    assert!(page.headers()[LOCATION].to_str().expect("ascii").starts_with("/login?next=%2Fdevice"));

    let refused = browser()
        .post(format!("{base}/login"))
        .form(&[("user", "alice"), ("password", "nope"), ("next", "/")])
        .send()
        .await
        .expect("sends");
    assert!(refused.headers()[LOCATION].to_str().expect("ascii").contains("error="), "a wrong password is reported");
    let cookie = sign_in_page(&base, "alice", "correct horse battery").await;
    let page = http.get(&started.verification_url).header(COOKIE, &cookie).send().await.expect("sends");
    let html = page.text().await.expect("html");
    assert!(html.contains("Sign in <strong>home</strong> as <strong>alice</strong>"), "{html}");
    assert!(html.contains(&started.user_code));

    let foreign = http
        .post(format!("{base}/device"))
        .header(COOKIE, &cookie)
        .header("origin", "https://evil.example")
        .form(&[("code", started.user_code.as_str()), ("action", "approve")])
        .send()
        .await
        .expect("sends");
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN, "approvals posted from other sites are refused");
    let approved = http
        .post(format!("{base}/device"))
        .header(COOKIE, &cookie)
        .header("origin", &base)
        .form(&[("code", started.user_code.to_lowercase().as_str()), ("action", "approve")])
        .send()
        .await
        .expect("sends");
    assert_eq!(approved.status(), StatusCode::OK);
    let DevicePollReply::Approved { login } = poll().await else {
        panic!("the device is approved");
    };
    assert_eq!(login.user, "alice");
    assert_eq!(poll().await, DevicePollReply::Gone, "a device code works once");
    let listing =
        api(&http, reqwest::Method::GET, format!("{base}/v1/listing")).bearer_auth(&login.token).send().await.expect("sends");
    assert_eq!(listing.status(), StatusCode::OK);
}

#[tokio::test]
async fn invites_let_people_sign_up() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    let invite = admin.invite(7).await.expect("invites");
    let base = start(data.path(), |_| Config::default()).await;
    let http = browser();
    assert_eq!(http.get(format!("{base}/signup")).send().await.expect("sends").status(), StatusCode::FORBIDDEN);
    let page = http.get(format!("{base}/signup?invite={invite}")).send().await.expect("sends");
    assert_eq!(page.status(), StatusCode::OK);
    let form = [
        ("user", "dave"),
        ("display_name", "Dave"),
        ("password", "correct horse battery"),
        ("invite", invite.as_str()),
        ("next", "/"),
    ];
    let signed_up = http.post(format!("{base}/signup")).form(&form).send().await.expect("sends");
    assert_eq!(signed_up.status(), StatusCode::SEE_OTHER);
    assert!(session_cookie(&signed_up).is_some());
    let again = http
        .post(format!("{base}/signup"))
        .form(&[("user", "eve"), ("password", "correct horse battery"), ("invite", invite.as_str())])
        .send()
        .await
        .expect("sends");
    assert_eq!(again.status(), StatusCode::FORBIDDEN, "an invite works once");
    assert_eq!(token(&base, "dave", "correct horse battery").await.len(), 64);

    let racing = admin.invite(7).await.expect("invites");
    let mut racers = tokio::task::JoinSet::new();
    for n in 0..8 {
        let (http, base, racing) = (browser(), base.clone(), racing.clone());
        racers.spawn(async move {
            let form = [("user", format!("racer{n}")), ("password", "correct horse battery".into()), ("invite", racing)];
            let response = http.post(format!("{base}/signup")).form(&form).send().await.expect("sends");
            session_cookie(&response).is_some()
        });
    }
    let signed_up = racers.join_all().await.into_iter().filter(|signed_up| *signed_up).count();
    assert_eq!(signed_up, 1, "one invite makes one account");

    let failing = admin.invite(7).await.expect("invites");
    let taken = http
        .post(format!("{base}/signup"))
        .form(&[("user", "dave"), ("password", "correct horse battery"), ("invite", failing.as_str())])
        .send()
        .await
        .expect("sends");
    assert_eq!(taken.status(), StatusCode::SEE_OTHER, "back to the form with an error");
    let retried = http
        .post(format!("{base}/signup"))
        .form(&[("user", "frank"), ("password", "correct horse battery"), ("invite", failing.as_str())])
        .send()
        .await
        .expect("sends");
    assert!(session_cookie(&retried).is_some(), "a failed sign-up gives the invite back");
}

/// What the stand-in provider remembers between requests.
#[derive(Default)]
struct Provider {
    challenges: HashMap<String, String>,
    tokens: HashMap<String, Value>,
    next_user: Option<Value>,
}

type Shared = Arc<Mutex<Provider>>;

async fn discovery(State(base): State<(Shared, String)>) -> Json<Value> {
    let base = base.1;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "userinfo_endpoint": format!("{base}/userinfo"),
    }))
}

async fn token_endpoint(
    State((provider, _)): State<(Shared, String)>,
    Form(form): Form<HashMap<String, String>>,
) -> (axum::http::StatusCode, Json<Value>) {
    let mut provider = provider.lock().expect("lock");
    let code = form.get("code").cloned().unwrap_or_default();
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let challenge = silt_challenge(&verifier);
    if provider.challenges.get(&code) != Some(&challenge) || form.get("client_secret").map(String::as_str) != Some("shh") {
        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"})));
    }
    let user = provider.next_user.clone().expect("a user to sign in");
    let access = format!("access-{code}");
    provider.tokens.insert(access.clone(), user);
    (axum::http::StatusCode::OK, Json(json!({"access_token": access, "token_type": "bearer"})))
}

fn silt_challenge(verifier: &str) -> String {
    let digest = sha2::Sha256::digest(verifier.as_bytes());
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in digest.chunks(3) {
        let mut buffer = [0u8; 3];
        buffer[..chunk.len()].copy_from_slice(chunk);
        let triple = (u32::from(buffer[0]) << 16) | (u32::from(buffer[1]) << 8) | u32::from(buffer[2]);
        for index in 0..=chunk.len() {
            out.push(char::from(ALPHABET[((triple >> (18 - 6 * index)) & 0x3f) as usize]));
        }
    }
    out
}

async fn userinfo(
    State((provider, _)): State<(Shared, String)>,
    headers: axum::http::HeaderMap,
) -> (axum::http::StatusCode, Json<Value>) {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    match provider.lock().expect("lock").tokens.get(token) {
        Some(user) => (axum::http::StatusCode::OK, Json(user.clone())),
        None => (axum::http::StatusCode::UNAUTHORIZED, Json(json!({}))),
    }
}

async fn github_emails(State((provider, _)): State<(Shared, String)>, headers: axum::http::HeaderMap) -> Json<Value> {
    let (_, user) = userinfo(State((provider, String::new())), headers).await;
    Json(json!([{"email": user.0["email_for_api"], "primary": true, "verified": true}]))
}

async fn provider() -> (Shared, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let shared = Shared::default();
    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token_endpoint))
        .route("/login/oauth/access_token", post(token_endpoint))
        .route("/userinfo", get(userinfo))
        .route("/user", get(userinfo))
        .route("/user/emails", get(github_emails))
        .with_state((shared.clone(), base.clone()));
    tokio::spawn(async move { axum::serve(listener, app).await });
    (shared, base)
}

/// Goes through a provider sign-in as the browser would; returns the
/// server's final answer.
async fn provider_sign_in(base: &str, provider: &Shared, kind: &str, query: &str) -> reqwest::Response {
    let http = browser();
    let start = http.get(format!("{base}/auth/{kind}/start?{query}")).send().await.expect("sends");
    assert_eq!(start.status(), StatusCode::SEE_OTHER);
    let authorize = reqwest::Url::parse(start.headers()[LOCATION].to_str().expect("ascii")).expect("url");
    let params: HashMap<String, String> = authorize.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["redirect_uri"], format!("{base}/auth/{kind}/callback"));
    let code = format!("code-{}", params["state"]);
    provider.lock().expect("lock").challenges.insert(code.clone(), params["code_challenge"].clone());
    let cookie = start.headers()[SET_COOKIE].to_str().expect("ascii").split(';').next().expect("cookie").to_owned();
    let callback = format!("{base}/auth/{kind}/callback?code={code}&state={}", params["state"]);
    let elsewhere = http.get(&callback).send().await.expect("sends");
    assert_eq!(elsewhere.status(), StatusCode::BAD_REQUEST, "a callback from another browser is refused");
    http.get(&callback).header(COOKIE, cookie).send().await.expect("sends")
}

#[tokio::test]
async fn oidc_and_github_sign_people_in_by_policy() {
    let (provider, issuer) = provider().await;
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    let invite = admin.invite(1).await.expect("invites");
    let base = start(data.path(), |_| {
        let mut config = Config::default();
        config.signup.policy = SignupPolicy::Domains;
        config.signup.domains = vec!["example.com".into()];
        config.auth.oidc = Some(Oidc {
            name: "Example SSO".into(),
            issuer: issuer.clone(),
            client_id: "silt".into(),
            client_secret: Some("shh".into()),
            client_secret_file: None,
            scopes: "openid email profile".into(),
        });
        config.auth.github = Some(silt_server::config::GitHub {
            client_id: "silt-gh".into(),
            client_secret: Some("shh".into()),
            client_secret_file: None,
            web_url: issuer.clone(),
            api_url: issuer.clone(),
        });
        config
    })
    .await;
    let login_page = browser().get(format!("{base}/login")).send().await.expect("sends").text().await.expect("html");
    assert!(login_page.contains("Continue with Example SSO") && login_page.contains("Continue with GitHub"));

    provider.lock().expect("lock").next_user = Some(
        json!({"sub": "u-1", "preferred_username": "Grace", "name": "Grace H", "email": "grace@example.com", "email_verified": true}),
    );
    let signed_in = provider_sign_in(&base, &provider, "oidc", "next=%2Fdevice%3Fcode%3DX").await;
    assert_eq!(signed_in.status(), StatusCode::SEE_OTHER, "{:?}", signed_in.text().await);
    assert_eq!(signed_in.headers()[LOCATION], "/device?code=X");
    assert!(session_cookie(&signed_in).is_some());
    let users = admin.users().await.expect("users");
    assert!(users.iter().any(|user| user.name == "grace" && user.email.as_deref() == Some("grace@example.com")));

    let again = provider_sign_in(&base, &provider, "oidc", "").await;
    assert_eq!(again.status(), StatusCode::SEE_OTHER, "the same identity signs in to the same account");
    assert_eq!(admin.users().await.expect("users").len(), users.len());

    provider.lock().expect("lock").next_user = Some(
        json!({"sub": "u-2", "preferred_username": "mallory", "email": "mallory@elsewhere.example", "email_verified": true}),
    );
    assert_eq!(
        provider_sign_in(&base, &provider, "oidc", "").await.status(),
        StatusCode::FORBIDDEN,
        "other domains need an invite"
    );
    provider.lock().expect("lock").next_user =
        Some(json!({"sub": "u-3", "preferred_username": "ivan", "email": "ivan@example.com", "email_verified": false}));
    assert_eq!(
        provider_sign_in(&base, &provider, "oidc", "").await.status(),
        StatusCode::FORBIDDEN,
        "unverified emails don't count"
    );
    let invited = provider_sign_in(&base, &provider, "oidc", &format!("invite={invite}")).await;
    assert_eq!(invited.status(), StatusCode::SEE_OTHER, "an invite lets anyone in");

    provider.lock().expect("lock").next_user =
        Some(json!({"id": 4242, "login": "Grace-GH", "name": "Grace H", "email_for_api": "grace@example.com"}));
    let github = provider_sign_in(&base, &provider, "github", "").await;
    assert_eq!(github.status(), StatusCode::SEE_OTHER, "{:?}", github.text().await);
    assert_eq!(
        admin.users().await.expect("users").iter().filter(|user| user.name.starts_with("grace")).count(),
        1,
        "a verified email links the GitHub identity to the existing account"
    );
}

const FAMILY: FamilyId = FamilyId(77);
const THREAD: ThreadId = ThreadId(78);

async fn change(base: &str, token: &str, change: OrgChange) -> StatusCode {
    api(&browser(), reqwest::Method::POST, format!("{base}/v1/org/change"))
        .bearer_auth(token)
        .json(&change)
        .send()
        .await
        .expect("sends")
        .status()
}

async fn listing(base: &str, token: &str) -> Listing {
    api(&browser(), reqwest::Method::GET, format!("{base}/v1/listing"))
        .bearer_auth(token)
        .send()
        .await
        .expect("sends")
        .json()
        .await
        .expect("listing")
}

#[tokio::test]
async fn the_server_s_one_org_decides_who_sees_a_project() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    for (name, is_admin) in [("root", true), ("alice", false), ("bob", false)] {
        admin.add_user(name, Some("correct horse battery"), is_admin).await.expect("adds");
    }
    let base = start(data.path(), |_| Config::default()).await;
    let [root, alice, bob] = [
        token(&base, "root", "correct horse battery").await,
        token(&base, "alice", "correct horse battery").await,
        token(&base, "bob", "correct horse battery").await,
    ];
    let named = || OrgChange::Name { name: "Acme".into() };
    assert_eq!(change(&base, &alice, named()).await, StatusCode::FORBIDDEN, "members don't change the org");
    assert_eq!(change(&base, &root, named()).await, StatusCode::NO_CONTENT);

    let thread = ThreadInfo {
        id: THREAD,
        family: FAMILY,
        repo: "github.com/acme/app".into(),
        created_ms: 1,
        lease: None,
        owner: String::new(),
        collaborators: Vec::new(),
    };
    let http = browser();
    let registered = api(&http, reqwest::Method::POST, format!("{base}/v1/threads"))
        .bearer_auth(&alice)
        .json(&thread)
        .send()
        .await
        .expect("sends");
    assert_eq!(registered.status(), StatusCode::NO_CONTENT);
    let family = Family::new();
    let delta = family.delta(
        ActorId(1),
        THREAD,
        Author::User,
        0,
        family.thread_head(THREAD),
        Op::Create {
            kind: InodeKind::File,
            parent: Parent::Root,
            name: "a.txt".into(),
            content: Content::Empty,
            executable: false,
        },
    );
    let pushed = api(&http, reqwest::Method::POST, format!("{base}/v1/families/{FAMILY}/deltas"))
        .bearer_auth(&alice)
        .json(&PushRequest { deltas: vec![delta] })
        .send()
        .await
        .expect("sends");
    assert_eq!(pushed.status(), StatusCode::OK);
    assert_eq!(listing(&base, &bob).await.threads.len(), 1, "everyone on the server is in its org");

    let private = OrgChange::DefaultVisibility { visibility: Visibility::Private };
    assert_eq!(change(&base, &root, private).await, StatusCode::NO_CONTENT);
    assert!(listing(&base, &bob).await.threads.is_empty(), "the org's default now keeps it to its owner");
    assert_eq!(listing(&base, &alice).await.threads.len(), 1);
    let open_project = VisibilityRequest { repo: Some(thread.repo.clone()), thread: None, visibility: Visibility::Org };
    let set = |token: &str| {
        api(&http, reqwest::Method::PUT, format!("{base}/v1/visibility")).bearer_auth(token.to_owned()).json(&open_project)
    };
    assert_eq!(set(&bob).send().await.expect("sends").status(), StatusCode::FORBIDDEN);
    assert_eq!(set(&alice).send().await.expect("sends").status(), StatusCode::FORBIDDEN, "a project's visibility is the org's");
    assert_eq!(set(&root).send().await.expect("sends").status(), StatusCode::NO_CONTENT);
    assert_eq!(listing(&base, &bob).await.threads.len(), 1, "the project's setting wins over the org's default");

    let org = |token: &str| {
        let request = api(&http, reqwest::Method::GET, format!("{base}/v1/org")).bearer_auth(token.to_owned());
        async move { request.send().await.expect("sends").json::<OrgInfo>().await.expect("the org") }
    };
    let seen_by_bob = org(&bob).await;
    assert_eq!((seen_by_bob.name.as_str(), seen_by_bob.role, seen_by_bob.may_change), ("Acme", OrgRole::Member, false));
    assert_eq!(seen_by_bob.projects, vec!["github.com/acme/app".to_owned()]);
    let members: Vec<(&str, OrgRole)> = seen_by_bob.members.iter().map(|member| (member.user.as_str(), member.role)).collect();
    assert_eq!(
        members,
        [("alice", OrgRole::Member), ("bob", OrgRole::Member), ("owner", OrgRole::Admin), ("root", OrgRole::Admin)]
    );
    let seen_by_root = org(&root).await;
    assert_eq!((seen_by_root.role, seen_by_root.may_change), (OrgRole::Admin, true));

    let claim = |claims: &[&str]| OrgChange::Claims { claims: claims.iter().map(|claim| (*claim).to_owned()).collect() };
    assert_eq!(change(&base, &alice, claim(&["github.com/acme/*"])).await, StatusCode::FORBIDDEN, "admins claim");
    assert_eq!(
        change(&base, &root, claim(&["github.com/acme/*", "github.com/acme/app"])).await,
        StatusCode::BAD_REQUEST,
        "one server's claims don't overlap"
    );
    assert_eq!(change(&base, &root, claim(&["GitHub.com/Acme/*", "gitlab.acme.dev/**"])).await, StatusCode::NO_CONTENT);
    assert_eq!(org(&bob).await.claims, ["github.com/acme/*", "gitlab.acme.dev/**"], "members fetch them with the policy");
    assert_eq!(change(&base, &root, claim(&[])).await, StatusCode::NO_CONTENT);
    assert!(org(&bob).await.claims.is_empty());

    // What the org's admins preselect reaches its members with the policy.
    let defaults = silt_workspace::Defaults { agent: Some("claude-acp".into()), ..silt_workspace::Defaults::default() };
    let set_defaults = || OrgChange::Defaults { defaults: Box::new(defaults.clone()) };
    assert_eq!(change(&base, &alice, set_defaults()).await, StatusCode::FORBIDDEN, "admins preselect");
    assert_eq!(change(&base, &root, set_defaults()).await, StatusCode::NO_CONTENT);
    assert_eq!(org(&bob).await.defaults, defaults);

    // Only the policy: the thread goes to the trash, and nothing more comes in (ADR 0172).
    let everything = OrgSync { threads: true, unclaimed: true, agent_status: true, last_seen: false, artifacts: false };
    assert_eq!(org(&bob).await.sync, everything, "a server made before org sync keeps taking what it took");
    let policy_only = OrgSync::default();
    let preview = |token: &str, sync: OrgSync| {
        let request =
            api(&http, reqwest::Method::POST, format!("{base}/v1/org/sync/preview")).bearer_auth(token.to_owned()).json(&sync);
        async move { request.send().await.expect("sends") }
    };
    assert_eq!(preview(&alice, policy_only).await.status(), StatusCode::FORBIDDEN, "admins see what would go");
    let going: SyncLowering = preview(&root, policy_only).await.json().await.expect("the lowering");
    assert_eq!(
        (going.threads, going.projects.clone(), going.agent_status),
        (1, vec![("github.com/acme/app".to_owned(), 1)], true)
    );
    assert_eq!(change(&base, &root, OrgChange::Sync { sync: policy_only }).await, StatusCode::NO_CONTENT);
    assert!(listing(&base, &alice).await.threads.is_empty(), "the thread is in the trash");
    let register = |thread: &ThreadInfo| {
        api(&http, reqwest::Method::POST, format!("{base}/v1/threads")).bearer_auth(alice.clone()).json(thread).send()
    };
    let another = ThreadInfo { id: ThreadId(79), family: FamilyId(80), ..thread.clone() };
    assert_eq!(register(&another).await.expect("sends").status(), StatusCode::FORBIDDEN, "no threads taken");
    let pushed_again = api(&http, reqwest::Method::POST, format!("{base}/v1/families/{FAMILY}/deltas"))
        .bearer_auth(&alice)
        .json(&PushRequest { deltas: vec![] })
        .send()
        .await
        .expect("sends");
    assert_eq!(pushed_again.status(), StatusCode::FORBIDDEN);
    let restored =
        api(&http, reqwest::Method::POST, format!("{base}/v1/threads/{THREAD}/restore")).bearer_auth(&alice).send().await;
    assert_eq!(restored.expect("sends").status(), StatusCode::FORBIDDEN, "nor restored from the trash by its owner");

    // Raised again, the trash gives it back; outside the claims, a project's threads wait for the admin's say.
    let claimed_only = OrgSync { threads: true, unclaimed: false, agent_status: false, last_seen: true, artifacts: false };
    assert_eq!(change(&base, &root, claim(&["github.com/acme/*"])).await, StatusCode::NO_CONTENT);
    assert_eq!(change(&base, &root, OrgChange::Sync { sync: claimed_only }).await, StatusCode::NO_CONTENT);
    assert_eq!(listing(&base, &alice).await.threads.len(), 1, "back from the trash");
    let elsewhere = ThreadInfo { id: ThreadId(81), family: FamilyId(82), repo: "github.com/other/app".into(), ..thread.clone() };
    assert_eq!(register(&elsewhere).await.expect("sends").status(), StatusCode::FORBIDDEN, "not claimed");
    let chat = ThreadInfo { id: ThreadId(83), family: FamilyId(84), repo: "silt:chats".into(), ..thread.clone() };
    assert_eq!(register(&chat).await.expect("sends").status(), StatusCode::NO_CONTENT, "chats come with whole threads");
    let reported = api(&http, reqwest::Method::PUT, format!("{base}/v1/control/agents"))
        .bearer_auth(&alice)
        .json(&silt_proto::AgentsReport { agents: vec![], startable: vec![] })
        .send()
        .await
        .expect("sends");
    assert_eq!(reported.status(), StatusCode::FORBIDDEN, "agent status is off");
    assert_eq!(org(&bob).await.sync, claimed_only);
}

#[tokio::test]
async fn admins_run_the_orgs_people_from_the_web_ui() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    for (name, is_admin) in [("root", true), ("alice", false), ("bob", false)] {
        admin.add_user(name, Some("correct horse battery"), is_admin).await.expect("adds");
    }
    let base = start(data.path(), |_| Config::default()).await;
    let [root, alice, bob] = [
        token(&base, "root", "correct horse battery").await,
        token(&base, "alice", "correct horse battery").await,
        token(&base, "bob", "correct horse battery").await,
    ];
    let http = browser();
    let people = |token: &str| {
        let request = api(&http, reqwest::Method::GET, format!("{base}/v1/org/people")).bearer_auth(token.to_owned());
        async move { request.send().await.expect("sends") }
    };
    let change = |token: &str, change: PeopleChange| {
        let request =
            api(&http, reqwest::Method::POST, format!("{base}/v1/org/people")).bearer_auth(token.to_owned()).json(&change);
        async move { request.send().await.expect("sends") }
    };
    assert_eq!(people(&alice).await.status(), StatusCode::FORBIDDEN, "members don't manage people");
    assert_eq!(change(&alice, PeopleChange::SignOut { user: "bob".into() }).await.status(), StatusCode::FORBIDDEN);

    // An invite that makes an admin; its link shows once, and the list tells it by its last characters.
    let invited: PeopleReply = change(&root, PeopleChange::Invite { days: 7, admin: true }).await.json().await.expect("reply");
    let link = invited.link.expect("a link");
    assert!(link.starts_with(&format!("{base}/signup?invite=")), "{link}");
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    let invite = listed.invites.first().expect("listed").clone();
    assert!(invite.admin && link.ends_with(&invite.hint) && invite.created_by.as_deref() == Some("root"), "{invite:?}");
    assert_eq!(change(&root, PeopleChange::RevokeInvite { id: invite.id }).await.status(), StatusCode::OK);
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    assert!(listed.invites.is_empty());
    assert!(listed.people.iter().any(|person| person.user == "root" && person.you));

    // Machines show the policy they last fetched.
    let fetch_org = |token: &str| api(&http, reqwest::Method::GET, format!("{base}/v1/org")).bearer_auth(token.to_owned()).send();
    assert_eq!(fetch_org(&bob).await.expect("sends").status(), StatusCode::OK);
    let policy =
        OrgChange::Policy { policy: Box::new(silt_workspace::Policy { sandbox: true, ..silt_workspace::Policy::default() }) };
    assert_eq!(org_change(&base, &root, policy).await, StatusCode::NO_CONTENT);
    let machine_of = |listed: &OrgPeople, user: &str| {
        listed
            .people
            .iter()
            .find(|person| person.user == user)
            .and_then(|person| person.machines.first().cloned())
            .expect("a machine")
    };
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    let bobs = machine_of(&listed, "bob");
    assert!(bobs.policy_ms.is_some_and(|fetched| fetched < listed.policy_ms), "not up to date: {bobs:?}");
    assert_eq!(bobs.last_seen_ms, None, "last seen is hidden unless the org shows it");
    assert_eq!(fetch_org(&bob).await.expect("sends").status(), StatusCode::OK);
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    assert_eq!(machine_of(&listed, "bob").policy_ms, Some(listed.policy_ms), "up to date");

    // Roles and accounts, never leaving the org without an admin.
    assert_eq!(change(&root, PeopleChange::Role { user: "owner".into(), admin: false }).await.status(), StatusCode::OK);
    assert_eq!(change(&root, PeopleChange::Role { user: "root".into(), admin: false }).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(change(&root, PeopleChange::Role { user: "bob".into(), admin: true }).await.status(), StatusCode::OK);
    let reset: PeopleReply =
        change(&root, PeopleChange::ResetPassword { user: "alice".into() }).await.json().await.expect("reply");
    let password = reset.password.expect("a password");
    assert_eq!(password_login(&base, "alice", "correct horse battery").await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(password_login(&base, "alice", &password).await.status(), StatusCode::OK);

    // Removing a member signs them out everywhere, and lists them as former.
    assert_eq!(change(&bob, PeopleChange::Remove { user: "alice".into() }).await.status(), StatusCode::OK);
    let refused = fetch_org(&alice).await.expect("sends");
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let reply: silt_proto::ErrorReply = refused.json().await.expect("a reply");
    assert_eq!(reply, silt_proto::ErrorReply::Departed, "her machine hears she's no longer a member, not just signed out");
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    assert!(listed.people.iter().all(|person| person.user != "alice"));
    assert_eq!(
        listed.former.first().map(|former| (former.user.as_str(), former.removed_by.as_deref())),
        Some(("alice", Some("bob")))
    );
    assert_eq!(
        change(&root, PeopleChange::SignOut { user: "alice".into() }).await.status(),
        StatusCode::BAD_REQUEST,
        "no longer a member"
    );

    // A member leaves from their machine, which may have left before it could say so.
    let left = api(&http, reqwest::Method::POST, format!("{base}/v1/org/leave"))
        .bearer_auth(&bob)
        .json(&silt_proto::LeaveRequest { left_ms: 1_700_000_000_000 })
        .send()
        .await
        .expect("sends");
    assert_eq!(left.status(), StatusCode::NO_CONTENT);
    let reply: silt_proto::ErrorReply = fetch_org(&bob).await.expect("sends").json().await.expect("a reply");
    assert_eq!(reply, silt_proto::ErrorReply::Departed);
    let listed: OrgPeople = people(&root).await.json().await.expect("people");
    let bob_left = listed.former.iter().find(|former| former.user == "bob").expect("listed");
    assert_eq!((bob_left.removed_by.as_deref(), bob_left.at_ms), (None, 1_700_000_000_000), "left, when the machine says");
}

/// [`change`], where a test's own `change` closure hides it.
async fn org_change(base: &str, token: &str, org_change: OrgChange) -> StatusCode {
    change(base, token, org_change).await
}

#[tokio::test]
async fn without_threads_a_server_takes_published_artifacts_and_agent_status_if_its_org_does() {
    let data = tempfile::tempdir().expect("temp dir");
    let admin = Admin::open(data.path()).await.expect("opens");
    for (name, is_admin) in [("root", true), ("alice", false), ("bob", false)] {
        admin.add_user(name, Some("correct horse battery"), is_admin).await.expect("adds");
    }
    let base = start(data.path(), |_| Config::default()).await;
    let [root, alice, bob] = [
        token(&base, "root", "correct horse battery").await,
        token(&base, "alice", "correct horse battery").await,
        token(&base, "bob", "correct horse battery").await,
    ];
    let http = browser();
    let sync = |artifacts: bool| OrgSync { threads: false, unclaimed: false, agent_status: true, last_seen: false, artifacts };
    assert_eq!(org_change(&base, &root, OrgChange::Sync { sync: sync(false) }).await, StatusCode::NO_CONTENT);

    // A page, published from a thread the server doesn't hold.
    let html = b"<!doctype html><title>Plan</title><p>The plan</p>".to_vec();
    let hash = silt_store::BlobStore::hash(&html);
    let put =
        || api(&http, reqwest::Method::PUT, format!("{base}/v1/blobs/{hash}")).bearer_auth(&alice).body(html.clone()).send();
    assert_eq!(put().await.expect("sends").status(), StatusCode::FORBIDDEN, "policy only takes no blobs");
    assert_eq!(org_change(&base, &root, OrgChange::Sync { sync: sync(true) }).await, StatusCode::NO_CONTENT);
    assert_eq!(put().await.expect("sends").status(), StatusCode::NO_CONTENT);
    let request = PublishRequest {
        thread: ThreadId(501),
        artifact: "plan".into(),
        version: 3,
        title: "The plan".into(),
        kind: "html".into(),
        media_type: "text/html".into(),
        blob: hash.to_string(),
        style: None,
    };
    let published: Published = api(&http, reqwest::Method::POST, format!("{base}/v1/published"))
        .bearer_auth(&alice)
        .json(&request)
        .send()
        .await
        .expect("sends")
        .json()
        .await
        .expect("published");
    let url = published.url.clone().expect("its page");
    let page = http.get(&url).send().await.expect("sends");
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.text().await.expect("text").contains("published by alice"));
    let content = http.get(format!("{url}/content")).send().await.expect("sends");
    assert!(
        content.headers()[reqwest::header::CONTENT_SECURITY_POLICY].to_str().expect("text").starts_with("sandbox allow-scripts")
    );
    assert!(content.text().await.expect("text").contains("The plan"));
    let listed: Vec<Published> = api(&http, reqwest::Method::GET, format!("{base}/v1/published"))
        .bearer_auth(&alice)
        .send()
        .await
        .expect("sends")
        .json()
        .await
        .expect("listed");
    assert_eq!(listed.iter().map(|one| (one.title.as_str(), one.version)).collect::<Vec<_>>(), [("The plan", 3)]);

    // Lowering takes it down, after saying so; raising brings it back.
    let going: SyncLowering = api(&http, reqwest::Method::POST, format!("{base}/v1/org/sync/preview"))
        .bearer_auth(&root)
        .json(&sync(false))
        .send()
        .await
        .expect("sends")
        .json()
        .await
        .expect("the lowering");
    assert_eq!(going.artifacts, 1);
    assert_eq!(org_change(&base, &root, OrgChange::Sync { sync: sync(false) }).await, StatusCode::NO_CONTENT);
    assert_eq!(http.get(&url).send().await.expect("sends").status(), StatusCode::NOT_FOUND);
    assert_eq!(org_change(&base, &root, OrgChange::Sync { sync: sync(true) }).await, StatusCode::NO_CONTENT);
    assert_eq!(http.get(&url).send().await.expect("sends").status(), StatusCode::OK);
    let unpublish = |token: &str| {
        api(&http, reqwest::Method::POST, format!("{base}/v1/published/{}/unpublish", published.id))
            .bearer_auth(token.to_owned())
            .send()
    };
    assert_eq!(unpublish(&bob).await.expect("sends").status(), StatusCode::NOT_FOUND, "only its publisher takes it down");
    assert_eq!(unpublish(&alice).await.expect("sends").status(), StatusCode::NO_CONTENT);
    assert_eq!(http.get(&url).send().await.expect("sends").status(), StatusCode::NOT_FOUND);

    // An agent in a thread the server doesn't hold: its person's other devices see it, with its title.
    let report = silt_proto::AgentsReport {
        agents: vec![silt_proto::AgentReport {
            title: Some("Fix the login".into()),
            project: Some("github.com/acme/app".into()),
            thread: ThreadId(502),
            agent: "Claude Code".into(),
            agent_id: "claude-acp".into(),
            state: silt_proto::AgentState::Working,
            permissions: Vec::new(),
            questions: Vec::new(),
            queued: 0,
            preset: String::new(),
            sign_in: None,
            background: 0,
            terminal: false,
        }],
        startable: Vec::new(),
    };
    let reported =
        api(&http, reqwest::Method::PUT, format!("{base}/v1/control/agents")).bearer_auth(&alice).json(&report).send().await;
    assert_eq!(reported.expect("sends").status(), StatusCode::NO_CONTENT);
    let phone = token(&base, "alice", "correct horse battery").await;
    let running = listing(&base, &phone).await.running;
    assert_eq!(
        running.iter().map(|elsewhere| elsewhere.agent.title.as_deref()).collect::<Vec<_>>(),
        [Some("Fix the login")],
        "her phone sees the agent, named"
    );
    assert!(listing(&base, &bob).await.running.is_empty(), "nobody else does");
}

#[tokio::test]
async fn tailscale_serve_headers_sign_in_and_respect_signup_and_allowlist() {
    let data = tempfile::tempdir().expect("temp dir");
    let base = start(data.path(), |_| {
        let mut config = Config::default();
        config.auth.passwords = false;
        config.auth.tailscale = Some(Tailscale { name: "Tailscale".into(), allow: vec!["@example.com".into()] });
        config.signup.policy = SignupPolicy::Invite;
        config
    })
    .await;
    let http = browser();

    // Login page offers Tailscale sign-in and omits password form.
    let login_html = http.get(format!("{base}/login")).send().await.expect("gets").text().await.expect("text");
    assert!(login_html.contains("/auth/tailscale/start"), "{login_html}");
    assert!(login_html.contains("Continue with Tailscale"), "{login_html}");
    assert!(!login_html.contains("name=\"password\""), "{login_html}");

    // Missing header, tagged node, and disallowed domain are refused.
    assert_eq!(http.get(format!("{base}/auth/tailscale/start")).send().await.expect("gets").status(), StatusCode::FORBIDDEN);
    assert_eq!(
        http.get(format!("{base}/auth/tailscale/start"))
            .header("Tailscale-User-Login", "tagged-devices")
            .send()
            .await
            .expect("gets")
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http.get(format!("{base}/auth/tailscale/start"))
            .header("Tailscale-User-Login", "stranger@other.test")
            .send()
            .await
            .expect("gets")
            .status(),
        StatusCode::FORBIDDEN
    );

    // Allowed Tailscale user still respects invite-only signup policy until invited.
    let no_invite = http
        .get(format!("{base}/auth/tailscale/start"))
        .header("Tailscale-User-Login", "ada@example.com")
        .header("Tailscale-User-Name", "Ada Lovelace")
        .send()
        .await
        .expect("gets");
    assert_eq!(no_invite.status(), StatusCode::FORBIDDEN);
    assert!(no_invite.text().await.expect("text").contains("needs an invite"));

    // With an invite, first sign-in creates and links the account and sets a session cookie.
    let admin = Admin::open(data.path()).await.expect("admin");
    let invite = admin.invite(7).await.expect("invite");
    let first = http
        .get(format!("{base}/auth/tailscale/start?next=%2Fapp%2F&invite={invite}"))
        .header("Tailscale-User-Login", "Ada@Example.com")
        .header("Tailscale-User-Name", "Ada Lovelace")
        .send()
        .await
        .expect("gets");
    assert_eq!(first.status(), StatusCode::SEE_OTHER);
    assert_eq!(first.headers().get(LOCATION).and_then(|v| v.to_str().ok()), Some("/app/"));
    let cookie = session_cookie(&first).expect("session cookie");
    let home = http.get(format!("{base}/")).header(COOKIE, &cookie).send().await.expect("gets");
    assert_eq!(home.status(), StatusCode::OK);
    assert!(home.text().await.expect("text").contains("Signed in as <strong>ada</strong>"));
    let users = admin.users().await.expect("users");
    assert!(users.iter().any(|user| user.name == "ada" && user.email.as_deref() == Some("ada@example.com")));

    // Subsequent sign-ins need no invite and reuse the same account.
    let again = http
        .get(format!("{base}/auth/tailscale/start?next=%2F"))
        .header("Tailscale-User-Login", "ada@example.com")
        .send()
        .await
        .expect("gets");
    assert_eq!(again.status(), StatusCode::SEE_OTHER);
    assert!(session_cookie(&again).is_some());
    assert_eq!(admin.users().await.expect("users").len(), users.len(), "reused existing user");
}
