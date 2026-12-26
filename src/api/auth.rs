use std::{
    net::{IpAddr, SocketAddr},
    sync::{LazyLock, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json, extract,
    response::{IntoResponse, Response},
};
use axum_extra::extract::{
    CookieJar,
    cookie::{Cookie, SameSite},
};
use hmac::{Hmac, Mac};
use http::{HeaderMap, StatusCode};
use jwt::{SignWithKey, VerifyWithKey};
use rustc_hash::FxHashMap;
use serde::Deserialize;
use sha2::Sha256;

use crate::{ApiError, config::Config, db::User};

use super::State;

pub const AUTH_COOKIE: &str = "auth";
static KEY: OnceLock<Hmac<Sha256>> = OnceLock::new();
/// Checked against for unknown users, so they take as long as wrong passwords
static DUMMY_HASH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();

const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Failed logins per ip and username: (first failure, count)
type Failures = FxHashMap<(IpAddr, String), (Instant, u32)>;
static FAILURES: LazyLock<Mutex<Failures>> = LazyLock::new(Default::default);

/// Whether this ip has guessed at this username too often lately
fn throttled(failures: &Failures, key: &(IpAddr, String), now: Instant) -> bool {
    failures
        .get(key)
        .is_some_and(|&(first, count)| count >= MAX_FAILURES && now - first < FAILURE_WINDOW)
}

/// The proxy's view of who's asking, the last address it added. The server is
/// always behind one, so the header can be trusted
fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .last();
    forwarded
        .or_else(|| headers.get("x-real-ip")?.to_str().ok())?
        .trim()
        .parse()
        .ok()
}

fn record_failure(failures: &mut Failures, key: (IpAddr, String), now: Instant) {
    failures.retain(|_, (first, _)| now - *first < FAILURE_WINDOW);
    failures.entry(key).or_insert((now, 0)).1 += 1;
}

fn create_cookie(config: &Config, user: &User) -> Cookie<'static> {
    let mut claims = FxHashMap::default();
    claims.insert("sub", user.username.to_string());
    let now = jiff::Timestamp::now();
    claims.insert("iat", now.as_second().to_string());
    // Exact enough to tell from a sign out in the same second
    claims.insert("iat_ms", now.as_millisecond().to_string());
    Cookie::build((
        AUTH_COOKIE,
        claims
            .sign_with_key(
                KEY.get_or_init(|| Hmac::new_from_slice(config.jwt_secret.as_bytes()).unwrap()),
            )
            .unwrap(),
    ))
    .http_only(true)
    .same_site(SameSite::Lax)
    .secure(!cfg!(debug_assertions))
    .permanent()
    .build()
}

fn verify_cookie(config: &Config, token: &str) -> Option<FxHashMap<String, String>> {
    token
        .verify_with_key(
            KEY.get_or_init(|| Hmac::new_from_slice(config.jwt_secret.as_bytes()).unwrap()),
        )
        .ok()
}

pub async fn authenticate<'a>(
    state: &State,
    cookie: Option<&Cookie<'a>>,
) -> Result<User, ApiError> {
    let Some(auth_cookie) = cookie else {
        tracing::debug!("no cookie");
        return Err(ApiError::Unauthorized);
    };

    let Some(claims) = verify_cookie(&state.config, auth_cookie.value()) else {
        return Err(ApiError::Unauthorized);
    };
    let Some(username) = claims.get("sub") else {
        return Err(ApiError::Unauthorized);
    };
    let parse = |key| claims.get(key).and_then(|v| v.parse::<i64>().ok());
    let issued = parse("iat_ms")
        .or(parse("iat").map(|s| s * 1000))
        .unwrap_or(0);

    let Some(user) = User::get_by_username(username, &state.sqlite).await? else {
        return Err(ApiError::Unauthorized);
    };
    // Signed out everywhere, or the password changed, since
    if issued < user.signed_out_at {
        return Err(ApiError::Unauthorized);
    }
    seen(state, &user.username);

    Ok(user)
}

/// Last time each user was seen, written at most every SEEN_EVERY
static SEEN: LazyLock<Mutex<FxHashMap<String, Instant>>> = LazyLock::new(Default::default);
const SEEN_EVERY: Duration = Duration::from_secs(5 * 60);

fn seen(state: &State, username: &str) {
    let now = Instant::now();
    {
        let mut seen = SEEN.lock().unwrap();
        if seen
            .get(username)
            .is_some_and(|&last| now - last < SEEN_EVERY)
        {
            return;
        }
        seen.insert(username.to_string(), now);
    }
    let (sqlite, username) = (state.sqlite.clone(), username.to_string());
    tokio::spawn(async move {
        let now = jiff::Timestamp::now().as_second();
        let res = sqlx::query!(
            "UPDATE users SET last_seen_at = ?1 WHERE username = ?2",
            now,
            username
        )
        .execute(&sqlite)
        .await;
        if let Err(err) = res {
            tracing::warn!("couldn't note {username} was seen: {err}");
        }
    });
}

/// A fresh cookie, for a user whose others were just signed out. On the
/// path login's has, so it replaces that one
pub fn sign_in(config: &Config, user: &User) -> Cookie<'static> {
    let mut cookie = create_cookie(config, user);
    cookie.set_path(format!(
        "{}/api",
        config.domain.path().trim_end_matches('/')
    ));
    cookie
}

pub async fn authenticate_admin(state: &State, cookies: &CookieJar) -> Result<User, ApiError> {
    let user = authenticate(state, cookies.get(AUTH_COOKIE)).await?;
    if !user.admin {
        return Err(ApiError::Unauthorized);
    }
    Ok(user)
}

#[derive(Debug, Deserialize)]
pub struct Login {
    username: String,
    password: String,
}

pub async fn login(
    extract::State(state): extract::State<State>,
    extract::ConnectInfo(addr): extract::ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(Login { username, password }): Json<Login>,
) -> Result<Response, ApiError> {
    let ip = client_ip(&headers).unwrap_or(addr.ip());
    let key = (ip, username.clone());
    {
        let mut failures = FAILURES.lock().unwrap();
        if throttled(&failures, &key, Instant::now()) {
            tracing::warn!("Too many failed logins for {username} from {ip}");
            return Ok(
                (StatusCode::TOO_MANY_REQUESTS, "too many tries, wait a bit").into_response(),
            );
        }
        // Until it's right, so guesses sent at once all count
        record_failure(&mut failures, key.clone(), Instant::now());
    }

    let user = User::get_by_username(&username, &state.sqlite).await?;
    let hash = match &user {
        Some(user) => &user.hashed_pass,
        None => {
            DUMMY_HASH
                .get_or_init(|| User::hash_password("not a real password"))
                .await
        }
    };
    let verified = User::verify_password(&password, hash).await;
    let Some(user) = user.filter(|_| verified) else {
        tracing::debug!("Failed login for {username}");
        return Err(ApiError::Unauthorized);
    };
    FAILURES.lock().unwrap().remove(&key);
    let now = jiff::Timestamp::now().as_second();
    sqlx::query!(
        "UPDATE users SET last_login_at = ?1, last_seen_at = ?1 WHERE username = ?2",
        now,
        user.username
    )
    .execute(&state.sqlite)
    .await
    .map_err(|e| crate::db::Error::Update("users", e))?;

    let auth_cookie = create_cookie(&state.config, &user);

    Ok((
        StatusCode::OK,
        [("set-cookie", auth_cookie.encoded().to_string())],
        Json(user),
    )
        .into_response())
}

pub async fn check_auth(
    extract::State(state): extract::State<State>,
    cookies: CookieJar,
) -> Result<Json<User>, ApiError> {
    authenticate(&state, cookies.get(AUTH_COOKIE))
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttles_after_max_failures() {
        let mut failures = Failures::default();
        let key = (IpAddr::from([127, 0, 0, 1]), "me".to_string());
        let other = (IpAddr::from([127, 0, 0, 2]), "me".to_string());
        let now = Instant::now();
        for _ in 0..MAX_FAILURES {
            assert!(!throttled(&failures, &key, now));
            record_failure(&mut failures, key.clone(), now);
        }
        assert!(throttled(&failures, &key, now));
        assert!(!throttled(&failures, &other, now));
        // Over once the window passes
        let later = now + FAILURE_WINDOW;
        assert!(!throttled(&failures, &key, later));
        record_failure(&mut failures, other, later);
        assert!(!failures.contains_key(&key));
    }
}

#[cfg(test)]
mod client_ip_tests {
    use super::*;

    #[test]
    fn takes_the_address_the_proxy_added() {
        let mut headers = HeaderMap::new();
        assert_eq!(client_ip(&headers), None);
        headers.insert("x-real-ip", "10.0.0.5".parse().unwrap());
        assert_eq!(client_ip(&headers), Some(IpAddr::from([10, 0, 0, 5])));
        // What the client sent comes first, the proxy appends the real one
        headers.insert("x-forwarded-for", "1.2.3.4, 203.0.113.9".parse().unwrap());
        assert_eq!(client_ip(&headers), Some(IpAddr::from([203, 0, 113, 9])));
    }
}
