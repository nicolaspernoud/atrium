use super::user::{
    ADMINS_ROLE, AUTH_COOKIE, AdminToken, AuthResponse, LocalAuth, MAX_LOGIN_LEN, REDACTED, User,
    UserToken, create_user_cookie, user_to_token,
};
use crate::{
    appstate::{ConfigFile, ConfigLock, ConfigState, MAXMIND_READER, OptionalMaxMindReader},
    configuration::{Config, config_or_error},
    errors::ErrResponse,
    extract::Host,
    logger::city_from_ip,
};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::{
    Json,
    extract::{ConnectInfo, Path, State},
    response::IntoResponse,
};
use axum_extra::extract::cookie::{Cookie, PrivateCookieJar};
use http::StatusCode;
use std::net::SocketAddr;
use tracing::info;

pub async fn local_auth(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: PrivateCookieJar,
    State(config): State<ConfigState>,
    #[cfg(target_os = "linux")] State(jail): State<crate::OptionalJail>,
    Json(payload): Json<LocalAuth>,
) -> Result<(PrivateCookieJar, Json<AuthResponse>), (StatusCode, &'static str)> {
    // Find the user in configuration
    let (user, user_token) =
        match authenticate_local_user(&config, payload, MAXMIND_READER.get(), addr) {
            Ok(v) => v,
            Err(e) => {
                #[cfg(target_os = "linux")]
                if let Some(jail) = jail {
                    jail.report_failure(addr.ip()).await;
                }
                return Err(e);
            }
        };
    let cookie = create_user_cookie(&user_token, &config, addr, MAXMIND_READER.get(), user)?;

    Ok((
        jar.add(cookie),
        Json(AuthResponse {
            is_admin: user.roles.iter().any(|role| role == ADMINS_ROLE),
            xsrf_token: user_token.xsrf_token,
        }),
    ))
}

pub async fn logout(jar: PrivateCookieJar, host: Host) -> Result<PrivateCookieJar, ErrResponse> {
    let cookie = Cookie::build((AUTH_COOKIE, ""))
        .path("/")
        .domain(host.hostname().to_owned());
    Ok(jar.remove(cookie))
}

pub fn authenticate_local_user(
    config: &Config,
    payload: LocalAuth,
    reader: OptionalMaxMindReader,
    addr: SocketAddr,
) -> Result<(&User, UserToken), (StatusCode, &'static str)> {
    if payload.login.len() > MAX_LOGIN_LEN {
        return Err((StatusCode::UNAUTHORIZED, "user does not exist"));
    }
    let Some(user) = config.users.iter().find(|u| u.login == payload.login) else {
        info!(
            "AUTHENTICATION ERROR for {} from {} : user does not exist",
            payload.login,
            city_from_ip(addr, reader)
        );
        return Err((StatusCode::UNAUTHORIZED, "user does not exist"));
    };

    // Check if the given password is correct
    let parsed_hash = PasswordHash::new(&user.password).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not compute password hash",
        )
    })?;
    Argon2::default()
        .verify_password(payload.password.trim().as_bytes(), &parsed_hash)
        .map_err(|_| {
            info!(
                "AUTHENTICATION ERROR for {} from {} : password does not match",
                user.login,
                city_from_ip(addr, reader)
            );
            (StatusCode::UNAUTHORIZED, "user is not authorized")
        })?;

    // Create a token payload from the user
    let user_token = user_to_token(user, config);
    Ok((user, user_token))
}

pub async fn get_users(
    State(config_file): State<ConfigFile>,
    State(config_lock): State<ConfigLock>,
    _admin: AdminToken,
) -> Result<Json<Vec<User>>, (StatusCode, &'static str)> {
    let _lock = config_lock.lock().await;
    let config = config_or_error(&config_file).await?;
    // Return all the users as Json
    Ok(Json(
        config
            .users
            .into_iter()
            .map(|mut u| {
                u.password = REDACTED.to_owned();
                u
            })
            .collect(),
    ))
}

pub async fn delete_user(
    State(config_file): State<ConfigFile>,
    State(config_lock): State<ConfigLock>,
    _admin: AdminToken,
    Path(user_login): Path<String>,
) -> Result<impl IntoResponse, impl IntoResponse> {
    let _lock = config_lock.lock().await;
    let mut config = config_or_error(&config_file).await?;
    // Find the user
    let Some(pos) = config.users.iter().position(|u| u.login == user_login) else {
        // If the user does not exist, respond with an error
        return Err((StatusCode::BAD_REQUEST, "user does not exist"));
    };
    // It is an existing user, delete it
    config.users.remove(pos);

    config
        .to_file_or_internal_server_error(&config_file)
        .await?;

    Ok((StatusCode::OK, "user deleted successfully"))
}

pub async fn add_user(
    State(config_file): State<ConfigFile>,
    State(config_lock): State<ConfigLock>,
    _admin: AdminToken,
    Json(mut payload): Json<User>,
) -> Result<impl IntoResponse, impl IntoResponse> {
    if payload.login.len() > MAX_LOGIN_LEN {
        return Err((StatusCode::BAD_REQUEST, "login too long"));
    }
    let _lock = config_lock.lock().await;
    // Clone the config
    let mut config = config_or_error(&config_file).await?;
    // Find the user
    if let Some(user) = config.users.iter_mut().find(|u| u.login == payload.login) {
        // It is an existing user, we only hash the password if it is not empty
        if !payload.password.is_empty() {
            hash_password(&mut payload)
                .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "password hash failed"))?;
        } else {
            payload.password = user.password.clone();
        }
        *user = payload;
    } else {
        // It is a new user, we need to hash the password
        if payload.password.is_empty() {
            return Err((StatusCode::NOT_ACCEPTABLE, "password is required"));
        }
        hash_password(&mut payload)
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "password hash failed"))?;
        config.users.push(payload);
    }

    config
        .to_file_or_internal_server_error(&config_file)
        .await?;

    Ok((StatusCode::CREATED, "user created or updated successfully"))
}

pub(crate) fn hash_password(payload: &mut User) -> Result<(), argon2::password_hash::Error> {
    let argon2 = Argon2::default();
    payload.password = argon2
        .hash_password(payload.password.trim().as_bytes())?
        .to_string();
    Ok(())
}

pub async fn whoami(token: UserToken) -> Json<User> {
    let user = User {
        login: token.login,
        password: REDACTED.to_owned(),
        roles: token.roles,
        info: token.info,
    };
    Json(user)
}

pub async fn list_services(
    State(config): State<ConfigState>,
    user: UserToken,
) -> Result<axum::Json<(Vec<crate::apps::App>, Vec<crate::davs::model::Dav>)>, StatusCode> {
    if user.share.is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(axum::Json((
        config
            .apps
            .iter()
            .filter(|app| !app.secured || user.has_role(&app.roles))
            .cloned()
            .map(|mut app| {
                app.login = REDACTED.to_owned();
                app.password = REDACTED.to_owned();
                app
            })
            .collect(),
        config
            .davs
            .iter()
            .filter(|dav| !dav.secured || user.has_role(&dav.roles))
            .cloned()
            .map(|mut dav| {
                dav.passphrase = None;
                dav
            })
            .collect(),
    )))
}
