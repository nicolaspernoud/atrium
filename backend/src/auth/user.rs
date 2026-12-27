use crate::{
    appstate::{ConfigState, MAXMIND_READER, OptionalMaxMindReader},
    configuration::Config,
    errors::ErrResponse,
    logger::city_from_ip,
    utils::{
        is_default, query_pairs_or_error, random_string, string_trim, vec_trim_remove_empties,
    },
};
use axum::{
    Extension, RequestPartsExt,
    extract::{ConnectInfo, FromRef, FromRequestParts, OptionalFromRequestParts, RawQuery},
    response::{IntoResponse, Response},
};
use axum_extra::{
    TypedHeader,
    extract::cookie::{Cookie, Key, PrivateCookieJar},
};
use headers::{Authorization, authorization::Basic};
use http::{StatusCode, request::Parts};
use serde::{Deserialize, Serialize};
use std::{convert::Infallible, net::SocketAddr};
use time::{Duration, OffsetDateTime};
use tracing::info;

use super::handlers::authenticate_local_user;

pub use super::share::Share;

pub static AUTH_COOKIE: &str = "ATRIUM_AUTH";
pub static ADMINS_ROLE: &str = "ADMINS";
pub static REDACTED: &str = "REDACTED";

pub const MAX_LOGIN_LEN: usize = 256;

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    #[serde(
        skip_serializing_if = "is_default",
        default,
        deserialize_with = "string_trim"
    )]
    pub given_name: String,
    #[serde(
        skip_serializing_if = "is_default",
        default,
        deserialize_with = "string_trim"
    )]
    pub family_name: String,
    #[serde(
        skip_serializing_if = "is_default",
        default,
        deserialize_with = "string_trim"
    )]
    pub email: String,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    #[serde(deserialize_with = "string_trim")]
    pub login: String,
    #[serde(
        skip_serializing_if = "is_default",
        default,
        deserialize_with = "string_trim"
    )]
    pub password: String,
    #[serde(
        default,
        skip_serializing_if = "is_default",
        deserialize_with = "vec_trim_remove_empties"
    )]
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub info: Option<UserInfo>,
}

/// Compact, stateless auth token embedded in the encrypted `ATRIUM_AUTH` cookie (and in `?token=` share links).
/// The wire format uses single-letter keys to keep cookies and URLs small.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserToken {
    #[serde(rename = "l", alias = "login")]
    pub login: String,
    #[serde(
        default,
        rename = "r",
        alias = "roles",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub roles: Vec<String>,
    #[serde(
        rename = "x",
        alias = "xsrf_token",
        skip_serializing_if = "Option::is_none"
    )]
    pub xsrf_token: Option<String>,
    #[serde(rename = "s", alias = "share", skip_serializing_if = "Option::is_none")]
    pub share: Option<Share>,
    #[serde(rename = "e", alias = "expires")]
    pub expires: i64,
    #[serde(rename = "i", alias = "info", skip_serializing_if = "Option::is_none")]
    pub info: Option<UserInfo>,
}

impl UserToken {
    pub(crate) fn from_json(
        serialized_user_token: &str,
    ) -> Result<Self, (StatusCode, &'static str)> {
        let user_token = serde_json::from_str::<Self>(serialized_user_token).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not deserialize user token",
            )
        })?;
        user_token.check_expires()
    }

    pub(crate) fn check_expires(self) -> Result<Self, (StatusCode, &'static str)> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if now > self.expires {
            Err((StatusCode::UNAUTHORIZED, "user token is expired"))
        } else {
            Ok(self)
        }
    }

    pub(crate) fn has_role(&self, roles: &[String]) -> bool {
        roles.iter().any(|role| self.roles.contains(role))
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct AdminToken(pub(crate) UserToken);

#[derive(Deserialize)]
pub struct LocalAuth {
    pub(crate) login: String,
    pub(crate) password: String,
}

#[derive(Deserialize, Serialize)]
pub struct AuthResponse {
    pub is_admin: bool,
    pub xsrf_token: Option<String>,
}

impl<S> FromRequestParts<S> for UserToken
where
    S: Send + Sync,
    Key: FromRef<S>,
    ConfigState: FromRef<S>,
    crate::OptionalJail: FromRef<S>,
{
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        #[cfg(target_os = "linux")]
        let jail = crate::OptionalJail::from_ref(state);
        let jar = PrivateCookieJar::from_request_parts(parts, state)
            .await
            .map_err(|_: Infallible| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;

        // Try to get user_token from the query
        let Ok(query) = RawQuery::from_request_parts(parts, state).await;
        if let Some(password) = query_pairs_or_error(query.0.as_deref())
            .ok()
            .and_then(|hm| hm.get("token").cloned())
        {
            let user_token = decrypt_user_token(AUTH_COOKIE, &jar, &password)
                .map(|mut t| {
                    t.xsrf_token = None;
                    t
                })
                .map_err(|e| (e.0, e.1).into_response())?;
            return Ok(user_token);
        }

        // OR Try to get the serialized user_token from the cookie jar
        if let Some(cookie) = jar.get(AUTH_COOKIE) {
            // Deserialize the user_token and return him/her
            let serialized_user_token = cookie.value();
            let user_token = UserToken::from_json(serialized_user_token)
                .map_err(|e| (e.0, e.1).into_response())?;
            return Ok(user_token);
        }

        // OR Try to get user_token from basic auth headers
        if let Ok(TypedHeader(Authorization(basic))) =
            <TypedHeader<Authorization<Basic>> as FromRequestParts<S>>::from_request_parts(
                parts, state,
            )
            .await
        {
            let user_token = if let Ok(token) =
                decrypt_user_token(AUTH_COOKIE, &jar, basic.password()).map(|mut t| {
                    t.xsrf_token = None;
                    t
                }) {
                token
            } else {
                let config = ConfigState::from_ref(state);

                let Extension(addr) = parts
                    .extract::<Extension<ConnectInfo<SocketAddr>>>()
                    .await
                    .map_err(|_| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "socket address unavailable",
                        )
                            .into_response()
                    })?;
                match authenticate_local_user(
                    &config,
                    LocalAuth {
                        login: basic.username().to_string(),
                        password: basic.password().to_string(),
                    },
                    MAXMIND_READER.get(),
                    addr.0,
                ) {
                    Ok(user) => {
                        let mut t = user.1;
                        t.xsrf_token = None;
                        t
                    }
                    Err(e) => {
                        #[cfg(target_os = "linux")]
                        if let Some(jail) = jail {
                            jail.report_failure(addr.0.ip()).await;
                        }
                        return Err((e.0, "no user found in basic auth").into_response());
                    }
                }
            };
            return Ok(user_token);
        }

        Err((
            StatusCode::UNAUTHORIZED,
            jar.remove(Cookie::build((AUTH_COOKIE, ""))),
            "xsrf token not provided or not matching",
        )
            .into_response())
    }
}

impl<S> OptionalFromRequestParts<S> for UserToken
where
    S: Send + Sync,
    Key: FromRef<S>,
    ConfigState: FromRef<S>,
    crate::OptionalJail: FromRef<S>,
{
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(
            <UserToken as FromRequestParts<S>>::from_request_parts(parts, state)
                .await
                .ok(),
        )
    }
}

pub(crate) fn decrypt_user_token(
    cookie_name: &str,
    jar: &PrivateCookieJar,
    encrypted_token: &str,
) -> Result<UserToken, (StatusCode, &'static str)> {
    let cookie =
        Cookie::parse_encoded(format!("{cookie_name}={encrypted_token}")).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not parse encrypted user token",
            )
        })?;
    let decrypted_cookie = jar.decrypt(cookie).ok_or({
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not decrypt user token",
        )
    })?;
    let serialized_user_token = decrypted_cookie.value();
    UserToken::from_json(serialized_user_token)
}

impl<S> FromRequestParts<S> for AdminToken
where
    S: Send + Sync,
    Key: FromRef<S>,
    ConfigState: FromRef<S>,
    crate::OptionalJail: FromRef<S>,
{
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let user = <UserToken as FromRequestParts<S>>::from_request_parts(parts, state).await?;
        if !user.roles.iter().any(|role| role == ADMINS_ROLE) {
            return Err((StatusCode::UNAUTHORIZED, "user is not in admin group").into_response());
        }
        if user.share.is_some() {
            return Err((
                StatusCode::FORBIDDEN,
                "share token cannot be used to access admin API",
            )
                .into_response());
        }
        let admin = AdminToken(user);
        Ok(admin)
    }
}

pub(crate) fn create_user_cookie(
    user_token: &UserToken,
    config: &Config,
    addr: SocketAddr,
    reader: OptionalMaxMindReader,
    user: &User,
) -> Result<Cookie<'static>, ErrResponse> {
    let encoded = serde_json::to_string(user_token)
        .map_err(|_| ErrResponse::S500("could not encode user"))?;
    let cookie = Cookie::build((AUTH_COOKIE, encoded))
        .domain(config.domain.clone())
        .path("/")
        .same_site(axum_extra::extract::cookie::SameSite::Lax)
        .secure(config.tls_mode.is_secure())
        .max_age(Duration::days(config.session_duration_days.unwrap_or(1)))
        .http_only(true)
        .build();
    info!(
        "AUTHENTICATION SUCCESS for {} from {}",
        user.login,
        city_from_ip(addr, reader)
    );
    Ok(cookie)
}

pub(crate) fn user_to_token(user: &User, config: &Config) -> UserToken {
    UserToken {
        login: user.login.clone(),
        roles: user.roles.clone(),
        xsrf_token: Some(random_string(16)),
        share: None,
        expires: (OffsetDateTime::now_utc()
            + Duration::days(config.session_duration_days.unwrap_or(1)))
        .unix_timestamp(),
        info: user.info.clone(),
    }
}

#[cfg(test)]
mod user_tests {
    use super::{Share, UserInfo, UserToken};
    use std::path::PathBuf;
    use time::{Duration, OffsetDateTime};

    #[test]
    fn test_expires_ok() {
        let user = UserToken {
            expires: (OffsetDateTime::now_utc() + Duration::seconds(1)).unix_timestamp(),
            ..Default::default()
        };
        assert!(user.check_expires().is_ok());
    }

    #[test]
    fn test_expires_error() {
        let user = UserToken {
            expires: (OffsetDateTime::now_utc() - Duration::seconds(1)).unix_timestamp(),
            ..Default::default()
        };
        assert!(user.check_expires().is_err());
    }

    #[test]
    fn test_token_roundtrip_keeps_all_read_fields() {
        let token = UserToken {
            login: "john.doe (shared by admin)".to_string(),
            roles: vec!["USERS".to_string()],
            xsrf_token: Some("oQbZ3kLmNa9xRt7v".to_string()),
            share: Some(Share {
                hostname: "files1.atrium.io".to_string(),
                path: PathBuf::from("/dira/file1"),
                share_with: Some("alice".to_string()),
                share_for_days: Some(7),
                writable: true,
            }),
            expires: (OffsetDateTime::now_utc() + Duration::days(1)).unix_timestamp(),
            info: Some(UserInfo {
                given_name: "John".to_string(),
                family_name: "Doe".to_string(),
                email: "john.doe@example.com".to_string(),
            }),
        };
        let json = serde_json::to_string(&token).expect("serialize token");
        // share_with and share_for_days are write-only: intentionally dropped
        let mut expected = token.clone();
        let share = expected.share.as_mut().expect("share");
        share.share_with = None;
        share.share_for_days = None;
        let decoded = UserToken::from_json(&json).expect("deserialize token");
        assert_eq!(decoded, expected);
    }

    #[test]
    fn test_token_deserializes_old_format() {
        let json = r#"{"login":"user","roles":["USERS"],"xsrf_token":"tok123","share":{"hostname":"files1.atrium.io","path":"/dira/file1","share_with":"alice","share_for_days":7,"writable":true},"expires":4102444800,"info":{"given_name":"John","family_name":"Doe","email":"john.doe@example.com"}}"#;
        let token = UserToken::from_json(json).expect("old format token");
        assert_eq!(token.login, "user");
        assert_eq!(token.roles, vec!["USERS".to_string()]);
        assert_eq!(token.xsrf_token.as_deref(), Some("tok123"));
        let share = token.share.expect("share");
        assert_eq!(share.hostname, "files1.atrium.io");
        assert_eq!(share.path, PathBuf::from("/dira/file1"));
        assert_eq!(share.share_with.as_deref(), Some("alice"));
        assert_eq!(share.share_for_days, Some(7));
        assert!(share.writable);
        let info = token.info.expect("info");
        assert_eq!(info.given_name, "John");
        assert_eq!(info.family_name, "Doe");
        assert_eq!(info.email, "john.doe@example.com");
    }

    #[test]
    fn test_token_deserializes_old_format_with_nulls() {
        let json = r#"{"login":"user","roles":[],"xsrf_token":null,"share":null,"expires":4102444800,"info":null}"#;
        let token = UserToken::from_json(json).expect("old format token with nulls");
        assert_eq!(token.login, "user");
        assert!(token.roles.is_empty());
        assert!(token.xsrf_token.is_none());
        assert!(token.share.is_none());
        assert!(token.info.is_none());
    }

    #[test]
    fn test_token_deserializes_minimal_new_format() {
        let json = r#"{"l":"user","x":"tok123","e":4102444800}"#;
        let token = UserToken::from_json(json).expect("minimal new format token");
        assert_eq!(token.login, "user");
        assert_eq!(token.xsrf_token.as_deref(), Some("tok123"));
        assert!(token.roles.is_empty());
        assert!(token.share.is_none());
        assert!(token.info.is_none());
    }

    #[test]
    fn test_token_serialized_size() {
        let share_token = UserToken {
            login: "john.doe (downloading)".to_string(),
            roles: vec![],
            xsrf_token: Some("oQbZ3kLmNa9xRt7v".to_string()),
            share: Some(Share {
                hostname: "files1.atrium.io".to_string(),
                path: PathBuf::from("/docs/2026/report final.pdf"),
                share_with: None,
                share_for_days: None,
                writable: false,
            }),
            expires: 1_767_225_600,
            info: None,
        };
        let json = serde_json::to_string(&share_token).expect("serialize share token");
        assert!(
            json.len() <= 160,
            "share token JSON regressed to {} bytes: {json}",
            json.len()
        );

        let user_token = UserToken {
            login: "john.doe".to_string(),
            roles: vec!["user".to_string(), "ADMINS".to_string()],
            xsrf_token: Some("oQbZ3kLmNa9xRt7v".to_string()),
            share: None,
            expires: 1_767_225_600,
            info: Some(UserInfo {
                given_name: "John".to_string(),
                family_name: "Doe".to_string(),
                email: "john.doe@example.com".to_string(),
            }),
        };
        let json = serde_json::to_string(&user_token).expect("serialize user token");
        assert!(
            json.len() <= 180,
            "user token JSON regressed to {} bytes: {json}",
            json.len()
        );
    }
}
