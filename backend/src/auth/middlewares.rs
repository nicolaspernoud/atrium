use super::user::UserToken;
use crate::{
    apps::AppWithUri,
    appstate::{ConfigState, MAXMIND_READER},
    auth::{AUTH_COOKIE, cookie_user::CookieUserToken},
    configuration::HostType,
    extract::Host,
    headers::XSRFToken,
    logger::city_from_ip,
    utils::is_path_within_base,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use axum_extra::{
    TypedHeader,
    extract::{
        PrivateCookieJar,
        cookie::{Cookie, SameSite},
    },
};
use http::{
    HeaderValue, Method, StatusCode,
    header::{COOKIE, InvalidHeaderValue, LOCATION, SET_COOKIE},
};
use std::{net::SocketAddr, path::PathBuf};
use tracing::info;

pub static AUTHENTICATED_USER_MAIL_HEADER: &str = "Remote-User";

#[derive(Debug, Clone, Copy)]
pub enum AuthError {
    Unauthorized,
    Forbidden,
}

pub async fn auth_middleware(
    State(config): State<ConfigState>,
    host_type: HostType,
    host: Host,
    user: Option<CookieUserToken>,
    mut req: Request,
    next: Next,
) -> Response {
    if host_type.secured() {
        let hostname = host.as_str();
        let domain = hostname.split(':').next().unwrap_or_default();
        match check_user_role_and_share(
            user.as_ref().map(|u| &u.0),
            &host_type,
            domain,
            req.uri().path(),
        ) {
            Ok(_) => {}
            Err(AuthError::Forbidden) => return StatusCode::FORBIDDEN.into_response(),
            Err(AuthError::Unauthorized) => {
                let mut res = StatusCode::FOUND.into_response();

                let mut login_url = config.full_domain();
                if config.single_proxy {
                    login_url = format!("{}/auth/oauth2login", config.full_domain());
                }

                if let Ok(hn) = HeaderValue::from_str(&login_url) {
                    res.headers_mut().append(LOCATION, hn);
                }
                let sanitized_hostname = hostname
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.' || *c == ':')
                    .collect::<String>();
                let cookie = Cookie::build((
                    "ATRIUM_REDIRECT",
                    format!("{}://{sanitized_hostname}", config.scheme()),
                ))
                .domain(config.domain.clone())
                .path("/")
                .same_site(SameSite::Lax)
                .secure(config.tls_mode.is_secure())
                .max_age(time::Duration::seconds(60))
                .http_only(false);
                if let Ok(header_value) = HeaderValue::from_str(&format!("{cookie}")) {
                    res.headers_mut().append(SET_COOKIE, header_value);
                }
                return res;
            }
        }
    }
    if !config.single_proxy && remove_auth_cookie(&mut req).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if let HostType::SkipVerifyReverseApp(app) | HostType::ReverseApp(app) = host_type
        && insert_authenticated_user_mail_header(&app, user.map(|u| u.0), &mut req).is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    next.run(req).await
}

pub async fn dav_auth_middleware(
    #[cfg(target_os = "linux")] State(jail): State<crate::OptionalJail>,
    mut app: HostType,
    host: Host,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    user: Option<UserToken>,
    mut req: Request,
    next: Next,
) -> Response {
    let method = req.method();
    let path = req.uri().path();
    let query = req.uri().query();

    let log_str = format!(
        "{} \"{}{}\" by {} from {}",
        method,
        app.host(),
        path,
        user.as_ref().map_or_else(|| "unknown user", |u| &u.login),
        city_from_ip(addr, MAXMIND_READER.get())
    );

    if method != Method::OPTIONS
        && app.secured()
        && let Err(err) = check_user_role_and_share(user.as_ref(), &app, host.hostname(), path)
    {
        #[cfg(target_os = "linux")]
        if let Some(jail) = jail {
            jail.report_failure(addr.ip()).await;
        }
        info!("FILE ACCESS DENIED: {log_str}");
        return match err {
            AuthError::Forbidden => StatusCode::FORBIDDEN.into_response(),
            AuthError::Unauthorized => Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header("www-authenticate", r#"Basic realm="server""#)
                .body(Body::empty())
                .expect("cannot fail")
                .into_response(),
        };
    }

    let unlogged_methods = [
        Method::OPTIONS,
        Method::HEAD,
        Method::from_bytes(b"LOCK").expect("infallible"),
        Method::from_bytes(b"UNLOCK").expect("infallible"),
        Method::from_bytes(b"PROPFIND").expect("infallible"),
    ];

    if !unlogged_methods.contains(method) && query.is_none_or(|q| q != "diskusage") {
        info!("FILE ACCESS: {log_str}");
    }

    // If we have a non writable share, alter the host so that is not writable
    if let Some(user) = &user
        && let Some(share) = &user.share
        && !share.writable
        && let HostType::Dav(dav) = &mut app
    {
        dav.writable = false;
        req.extensions_mut().insert(app);
    }

    next.run(req).await
}

pub async fn xsrf_middleware(
    xsrf_token: Option<TypedHeader<XSRFToken>>,
    user: Option<UserToken>,
    State(config): State<ConfigState>,
    jar: PrivateCookieJar,
    req: Request,
    next: Next,
) -> Response {
    if let Some(user) = user
        && let Some(user_xsrf) = user.xsrf_token
        && xsrf_token.as_ref().map(|v| &v.0.0) != Some(&user_xsrf)
    {
        (
            jar.remove(
                Cookie::build(AUTH_COOKIE)
                    .domain(config.domain.clone())
                    .path("/")
                    .same_site(axum_extra::extract::cookie::SameSite::Lax)
                    .secure(config.tls_mode.is_secure())
                    .http_only(true)
                    .build(),
            ),
            (
                StatusCode::FORBIDDEN,
                "xsrf token not provided or not matching",
            ),
        )
            .into_response()
    } else {
        next.run(req).await
    }
}

pub fn check_user_role_and_share(
    user: Option<&UserToken>,
    target: &HostType,
    hostname: &str,
    path: &str,
) -> Result<(), AuthError> {
    if let Some(user) = user {
        if user.has_role(target.roles()) {
            match &user.share {
                None => return Ok(()),
                Some(share) => {
                    if share.hostname == hostname
                        && let Ok(decoded_path) = urlencoding::decode(path)
                    {
                        let decoded_path = PathBuf::from(decoded_path.to_string());
                        if share.path == decoded_path
                            || is_path_within_base(&decoded_path, &share.path)
                        {
                            return Ok(());
                        }
                    }
                }
            }
        }
        return Err(AuthError::Forbidden);
    }
    Err(AuthError::Unauthorized)
}

fn remove_auth_cookie(req: &mut Request<Body>) -> Result<(), InvalidHeaderValue> {
    let mut new_cookies: Vec<String> = Vec::new();
    for c in req.headers_mut().get_all(COOKIE) {
        if let Ok(s) = c.to_str() {
            let filtered: Vec<&str> = s
                .split(';')
                .filter(|part| {
                    part.trim()
                        .split_once('=')
                        .is_none_or(|(name, _)| name.trim() != AUTH_COOKIE)
                })
                .filter(|part| !part.trim().is_empty())
                .collect();
            if !filtered.is_empty() {
                new_cookies.push(filtered.join("; "));
            }
        }
    }
    if new_cookies.is_empty() {
        req.headers_mut().remove(COOKIE);
    } else {
        req.headers_mut()
            .insert(COOKIE, new_cookies.join("; ").parse()?);
    }
    Ok(())
}

fn insert_authenticated_user_mail_header(
    app: &AppWithUri,
    user: Option<UserToken>,
    req: &mut Request<Body>,
) -> Result<(), InvalidHeaderValue> {
    let email = match (app.inner.forward_user_mail, user) {
        (true, Some(user)) => user.info.map(|info| info.email),
        _ => None,
    };
    if let Some(email) = email {
        req.headers_mut()
            .insert(AUTHENTICATED_USER_MAIL_HEADER, email.parse()?);
    } else {
        req.headers_mut().remove(AUTHENTICATED_USER_MAIL_HEADER);
    }
    Ok(())
}

#[cfg(test)]
mod check_user_has_role_or_forbid_tests {
    use crate::{
        apps::{App, AppWithUri},
        auth::middlewares::check_user_role_and_share,
        auth::user::UserToken,
        configuration::HostType,
    };

    #[test]
    fn test_no_user() {
        let user = None;
        let app: App = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        let res = check_user_role_and_share(user, &target, "", "");
        assert!(matches!(res, Err(super::AuthError::Unauthorized)));
    }

    #[test]
    fn test_user_has_all_roles() {
        let user = UserToken {
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app: App = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        assert!(check_user_role_and_share(Some(&user), &target, "", "").is_ok());
    }

    #[test]
    fn test_user_has_one_role() {
        let user = UserToken {
            roles: vec!["role1".to_string()],
            ..Default::default()
        };
        let app: App = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        assert!(check_user_role_and_share(Some(&user), &target, "", "").is_ok());
    }

    #[test]
    fn test_user_has_no_role() {
        let user = UserToken {
            roles: vec!["role3".to_string(), "role4".to_string()],
            ..Default::default()
        };
        let app: App = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        let res = check_user_role_and_share(Some(&user), &target, "", "");
        assert!(matches!(res, Err(super::AuthError::Forbidden)));
    }

    #[test]
    fn test_user_roles_are_empty() {
        let user = UserToken::default();
        let app = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        let res = check_user_role_and_share(Some(&user), &target, "", "");
        assert!(matches!(res, Err(super::AuthError::Forbidden)));
    }

    #[test]
    fn test_allowed_roles_are_empty() {
        let user = UserToken {
            roles: vec!["role1".to_string(), "role2".to_string()],
            ..Default::default()
        };
        let app = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        let res = check_user_role_and_share(Some(&user), &target, "", "");
        assert!(matches!(res, Err(super::AuthError::Forbidden)));
    }

    #[test]
    fn test_all_roles_are_empty() {
        let user = UserToken::default();
        let app = App {
            target: "www.example.com".to_string(), // to prevent failing when parsing url
            ..Default::default()
        };
        let app = AppWithUri::try_from_app(app, None).unwrap();
        let target = HostType::ReverseApp(Box::new(app));
        let res = check_user_role_and_share(Some(&user), &target, "", "");
        assert!(matches!(res, Err(super::AuthError::Forbidden)));
    }
}
