use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

use argon2::{Argon2, PasswordHasher, PasswordVerifier, password_hash::phc::PasswordHash};
use axum::{Json as AxumJson, extract::State, http::StatusCode, response::IntoResponse};
use jiff::SignedDuration;
use jsonwebtoken::{self, DecodingKey, EncodingKey, Header, Validation};
use lettre::message::Mailbox;
use rand::RngExt;
use real::RealIp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPool;
use tokio::{sync::Mutex, task};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::db::Timestamp;
use crate::{
    ACCESS_LIFETIME_MINUTES, CMS_CONFIG, CONFIG, REFRESH_LIFETIME,
    db::{
        fields::AuthUserFields,
        handles,
        models::{Configuration, MailTarget, Role},
        queries::QueryObj,
    },
    mail::client::{Msg, message},
    utils::{cmd_args::Args, errors::NurError},
};

// An email may contain 255 Unicode characters, each occupying up to four bytes.
const MAX_LOGIN_IDENTIFIER_BYTES: usize = 255 * 4;

pub(crate) fn valid_login_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_LOGIN_IDENTIFIER_BYTES
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct Claims {
    pub id: i32,
    pub role: Role,
    pub token_type: TokenType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    #[serde(default)]
    pub session_version: i64,
    iat: i64,
    exp: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TokenType {
    Access,
    Refresh,
}

impl Claims {
    pub fn access(id: i32, role: Role) -> Self {
        let now = Timestamp::now();
        Self {
            id,
            role,
            token_type: TokenType::Access,
            jti: None,
            session_version: 0,
            iat: now.as_second(),
            exp: (now + SignedDuration::from_mins(*ACCESS_LIFETIME_MINUTES)).as_second(),
        }
    }

    pub fn refresh(id: i32, role: Role, jti: String) -> Self {
        let now = Timestamp::now();
        Self {
            id,
            role,
            token_type: TokenType::Refresh,
            jti: Some(jti),
            session_version: 0,
            iat: now.as_second(),
            exp: (now + SignedDuration::from_hours(24 * *REFRESH_LIFETIME)).as_second(),
        }
    }
}

#[derive(Debug, Serialize)]
struct TokenPair {
    access: String,
    refresh: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TokenRefreshRequest {
    pub refresh: String,
}

pub struct VerificationCode {
    pub code: String,
    pub user_id: i32,
    email: String,
    pub created_at: Timestamp,
    pub failed_attempts: u8,
    password_fingerprint: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VerifyRequest {
    pub username: String,
    pub code: String,
}

// Global storage for verification codes
pub static VERIFICATION_CODES: LazyLock<Arc<Mutex<HashMap<String, VerificationCode>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"nur-cms-dummy-password")
        .expect("dummy password hash must be valid")
        .to_string()
});

pub(crate) fn email_two_factor_is_configured(config: &Configuration) -> bool {
    [
        config.mail_smtp.as_deref(),
        config.mail_user.as_deref(),
        config.mail_password.as_deref(),
    ]
    .into_iter()
    .all(|value| value.is_some_and(|value| !value.trim().is_empty()))
}

fn is_valid_mailbox(value: &str) -> bool {
    value.parse::<Mailbox>().is_ok()
}

/// Create a json web token (JWT)
pub async fn encode_jwt(claims: Claims) -> Result<String, NurError> {
    let encoding_key = EncodingKey::from_secret(CONFIG.read().await.jwt_secret.as_bytes())?;
    Ok(jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &encoding_key,
    )?)
}

/// Decode a json web token (JWT)
async fn decode_jwt_with_type(token: &str, expected: TokenType) -> Result<Claims, NurError> {
    let decoding_key = DecodingKey::from_secret(CONFIG.read().await.jwt_secret.as_bytes())
        .map_err(|_| NurError::Unauthorized)?;
    let claims = jsonwebtoken::decode::<Claims>(token, &decoding_key, &Validation::default())
        .map(|data| data.claims)
        .map_err(|_| NurError::Unauthorized)?;

    if claims.token_type != expected || claims.iat <= 0 || claims.exp <= claims.iat {
        return Err(NurError::Unauthorized);
    }

    let maximum_lifetime = match expected {
        TokenType::Access => ACCESS_LIFETIME_MINUTES.saturating_mul(60),
        TokenType::Refresh => REFRESH_LIFETIME.saturating_mul(24 * 60 * 60),
    };
    if claims.exp - claims.iat > maximum_lifetime
        || (expected == TokenType::Refresh && claims.jti.is_none())
    {
        return Err(NurError::Unauthorized);
    }

    Ok(claims)
}

/// Decode an access token used to authorize API requests.
pub async fn decode_jwt(token: &str) -> Result<Claims, NurError> {
    decode_jwt_with_type(token, TokenType::Access).await
}

/// Decode a refresh token used only by the refresh and logout endpoints.
pub async fn decode_refresh_jwt(token: &str) -> Result<Claims, NurError> {
    decode_jwt_with_type(token, TokenType::Refresh).await
}

async fn issue_token_pair(
    pool: &PgPool,
    user_id: i32,
    password_fingerprint: &[u8; 32],
    verification_email: Option<&str>,
) -> Result<TokenPair, NurError> {
    let jti = Uuid::new_v4().to_string();
    let mut refresh_claims = Claims::refresh(user_id, Role::Guest, jti.clone());
    let expires_at = refresh_claims.exp;
    let (role, session_version) = handles::insert_refresh_token(
        pool,
        &jti,
        user_id,
        password_fingerprint,
        verification_email,
        expires_at,
        Timestamp::now().as_second(),
    )
    .await?;
    let mut access_claims = Claims::access(user_id, role.clone());
    access_claims.session_version = session_version;
    refresh_claims.role = role;
    let access = encode_jwt(access_claims).await?;
    let refresh = encode_jwt(refresh_claims).await?;

    Ok(TokenPair { access, refresh })
}

async fn rotate_token_pair(
    pool: &PgPool,
    old_claims: &Claims,
    user_id: i32,
    role: Role,
) -> Result<Option<TokenPair>, NurError> {
    let Some(old_jti) = old_claims.jti.as_deref() else {
        return Ok(None);
    };
    let new_jti = Uuid::new_v4().to_string();
    let refresh_claims = Claims::refresh(user_id, role.clone(), new_jti.clone());
    let expires_at = refresh_claims.exp;
    let refresh = encode_jwt(refresh_claims).await?;
    let rotation = handles::rotate_refresh_token(
        pool,
        old_jti,
        &new_jti,
        user_id,
        expires_at,
        Timestamp::now().as_second(),
    )
    .await?;

    let handles::RefreshRotation::Rotated(session_version) = rotation else {
        return Ok(None);
    };
    let mut access_claims = Claims::access(user_id, role);
    access_claims.session_version = session_version;
    let access = encode_jwt(access_claims).await?;

    Ok(Some(TokenPair { access, refresh }))
}

pub async fn login(
    real_ip: RealIp,
    State((pool, args)): State<(PgPool, Args)>,
    AxumJson(credentials): AxumJson<Credentials>,
) -> Result<impl IntoResponse, NurError> {
    let ip = real_ip.ip();
    let username = credentials.username.clone();
    let password = credentials.password.clone();
    if !valid_login_identifier(&username)
        || password.is_empty()
        || password.len() > handles::MAX_AUTH_PASSWORD_BYTES
    {
        return Err(NurError::BadRequest("Invalid credentials.".into()));
    }
    match handles::select_auth_user_for_login(&pool, &username).await {
        Ok(user) => {
            let Some(mut user) = user else {
                let cred_password = password.clone();
                let _ = task::spawn_blocking(move || {
                    let hash = PasswordHash::new(&DUMMY_PASSWORD_HASH)?;
                    Argon2::default().verify_password(cred_password.as_bytes(), &hash)
                })
                .await;
                return Ok((
                    StatusCode::FORBIDDEN,
                    AxumJson(serde_json::json!({
                        "detail": "Incorrect credentials!",
                    })),
                )
                    .into_response());
            };

            let role = user.role.clone().ok_or(NurError::Unauthorized)?;
            let user_id = user.id.ok_or(NurError::Unauthorized)?;

            let pass_hash = user.password.unwrap_or_default().clone();
            let cred_password = password.clone();
            let password_fingerprint = Sha256::digest(pass_hash.as_bytes()).into();

            user.password = None;

            let verified_password = task::spawn_blocking(move || {
                let hash = PasswordHash::new(&pass_hash)?;
                Argon2::default().verify_password(cred_password.as_bytes(), &hash)
            })
            .await?;

            if verified_password.is_ok() {
                let config = CONFIG.read().await.clone();

                if !args.disable_two_factor && email_two_factor_is_configured(&config) {
                    let email = user
                        .email
                        .clone()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| {
                            NurError::ServiceUnavailable(
                                "Two-factor authentication is not configured.".into(),
                            )
                        })?;
                    let mail_user = config
                        .mail_user
                        .clone()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| {
                            NurError::ServiceUnavailable(
                                "Two-factor authentication is not configured.".into(),
                            )
                        })?;
                    if !is_valid_mailbox(&mail_user) {
                        error!("Two-factor authentication sender address is invalid");
                        return Err(NurError::ServiceUnavailable(
                            "Two-factor authentication is not configured.".into(),
                        ));
                    }
                    if !is_valid_mailbox(&email) {
                        error!(
                            user_id,
                            "Two-factor authentication recipient address is invalid"
                        );
                        return Err(NurError::ServiceUnavailable(
                            "Two-factor authentication is not configured.".into(),
                        ));
                    }
                    // Generate 7-digit random code
                    let verification_code: String = (0..7)
                        .map(|_| rand::rng().random_range(0..10).to_string())
                        .collect();

                    // Store code with timestamp
                    let verification_entry = VerificationCode {
                        code: verification_code.clone(),
                        user_id,
                        email: email.clone(),
                        created_at: Timestamp::now(),
                        failed_attempts: 0,
                        password_fingerprint,
                    };

                    VERIFICATION_CODES
                        .lock()
                        .await
                        .insert(username.clone(), verification_entry);

                    // Start cleanup task for this code
                    let username_cleanup = username.clone();
                    let verification_code_cleanup = verification_code.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(tokio::time::Duration::from_secs(300)).await; // 5 minutes
                        let mut codes = VERIFICATION_CODES.lock().await;
                        if codes
                            .get(&username_cleanup)
                            .is_some_and(|entry| entry.code == verification_code_cleanup)
                        {
                            codes.remove(&username_cleanup);
                            info!("Verification code for {username_cleanup} expired and removed");
                        }
                    });

                    let app_name = CMS_CONFIG.read().await.frontend_name.clone();
                    let text = mail_body(&verification_code, &app_name);

                    let target = MailTarget::new(email, true);
                    let msg = Msg::new(
                        mail_user,
                        app_name.clone(),
                        Some(format!("Your {app_name} code is: {verification_code}")),
                        text,
                        target,
                    );

                    if let Err(error) = message(msg).await {
                        let mut codes = VERIFICATION_CODES.lock().await;
                        if codes
                            .get(&username)
                            .is_some_and(|entry| entry.code == verification_code)
                        {
                            codes.remove(&username);
                        }
                        return Err(error);
                    }

                    info!("{ip} Send verification code");

                    return Ok((
                        StatusCode::OK,
                        AxumJson(serde_json::json!({
                            "detail": "Verification code sended to email!",
                        })),
                    )
                        .into_response());
                }

                if args.disable_two_factor {
                    warn!("Two-factor authentication is explicitly disabled");
                } else {
                    warn!(
                        "Email two-factor authentication is disabled because SMTP is not configured"
                    );
                }

                let tokens = issue_token_pair(&pool, user_id, &password_fingerprint, None).await?;
                handles::update_last_login(&pool, user_id).await?;

                info!("{ip} User {username} login, with role: {}", role.name);

                return Ok((
                    StatusCode::OK,
                    AxumJson(serde_json::json!({
                        "access": tokens.access,
                        "refresh": tokens.refresh,
                    })),
                )
                    .into_response());
            }

            error!("{ip} Wrong password for {username}!");

            Ok((
                StatusCode::FORBIDDEN,
                AxumJson(serde_json::json!({
                    "detail": "Incorrect credentials!",
                })),
            )
                .into_response())
        }
        Err(e) => {
            error!("{ip} Login {username} failed! {e}");

            Ok((
                StatusCode::BAD_REQUEST,
                AxumJson(serde_json::json!({
                    "detail": format!("Login {username} failed!"),
                })),
            )
                .into_response())
        }
    }
}

pub async fn verify(
    real_ip: RealIp,
    State((pool, _)): State<(PgPool, Args)>,
    AxumJson(request): AxumJson<VerifyRequest>,
) -> Result<impl IntoResponse, NurError> {
    let ip = real_ip.ip();
    let username = request.username;
    let provided_code = request.code;
    if !valid_login_identifier(&username)
        || provided_code.len() != 7
        || !provided_code.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(NurError::BadRequest("Invalid verification request.".into()));
    }

    // Check if code exists
    let verification_data = {
        let mut codes = VERIFICATION_CODES.lock().await;

        if let Some(mut verification) = codes.remove(&username) {
            // Check if code is still valid (max 5 minutes)
            let elapsed = Timestamp::now() - verification.created_at;
            if elapsed >= SignedDuration::from_mins(5) {
                return Ok((
                    StatusCode::BAD_REQUEST,
                    AxumJson(serde_json::json!({
                        "detail": "Verification code expired!",
                    })),
                )
                    .into_response());
            }

            // Check if code is correct
            if verification.code != provided_code {
                verification.failed_attempts = verification.failed_attempts.saturating_add(1);
                if verification.failed_attempts < 5 {
                    codes.insert(username.clone(), verification);
                }
                return Ok((
                    StatusCode::FORBIDDEN,
                    AxumJson(serde_json::json!({
                        "detail": "Invalid verification code!",
                    })),
                )
                    .into_response());
            }

            // Code is valid, remove it and return data
            Some(verification)
        } else {
            None
        }
    };

    match verification_data {
        Some(verification) => {
            let user_id = verification.user_id;
            let tokens = issue_token_pair(
                &pool,
                user_id,
                &verification.password_fingerprint,
                Some(&verification.email),
            )
            .await?;

            // Update last_login
            handles::update_last_login(&pool, user_id).await?;

            info!("{ip} User {username} verified successfully");

            Ok((
                StatusCode::OK,
                AxumJson(serde_json::json!({
                    "access": tokens.access,
                    "refresh": tokens.refresh,
                })),
            )
                .into_response())
        }
        None => {
            error!("{ip} No verification code found for {username}");
            Ok((
                StatusCode::FORBIDDEN,
                AxumJson(serde_json::json!({
                    "detail": "No verification code found or code expired!",
                })),
            )
                .into_response())
        }
    }
}

pub async fn refresh(
    State((pool, _)): State<(PgPool, Args)>,
    AxumJson(data): AxumJson<TokenRefreshRequest>,
) -> Result<impl IntoResponse, NurError> {
    match decode_refresh_jwt(&data.refresh).await {
        Ok(claims) => {
            let user_id = claims.id;

            let query_obj: QueryObj<AuthUserFields> = QueryObj {
                fields: vec![
                    AuthUserFields::ID,
                    AuthUserFields::Username,
                    AuthUserFields::Role,
                ],
                search_id: Some(user_id),
                ..Default::default()
            };

            if let Ok(resp) = handles::select_auth_user(&pool, query_obj).await
                && !resp.results.is_empty()
            {
                let username = resp.results[0].username.clone().unwrap_or_default();
                let role_name = resp.results[0]
                    .role
                    .clone()
                    .ok_or(NurError::Unauthorized)?
                    .name;

                let Some(tokens) =
                    rotate_token_pair(&pool, &claims, user_id, role_name.clone()).await?
                else {
                    return Ok((
                        StatusCode::FORBIDDEN,
                        AxumJson(serde_json::json!({
                            "detail": "Invalid refresh token",
                        })),
                    ));
                };

                info!("user {username} refresh, with role: {role_name}");

                return Ok((
                    StatusCode::OK,
                    AxumJson(serde_json::json!({
                        "access": tokens.access,
                        "refresh": tokens.refresh,
                    })),
                ));
            }

            Ok((
                StatusCode::UNAUTHORIZED,
                AxumJson(serde_json::json!({
                    "detail": "Invalid user in refresh token",
                })),
            ))
        }
        Err(_) => Ok((
            StatusCode::FORBIDDEN,
            AxumJson(serde_json::json!({
                "detail": "Invalid refresh token",
            })),
        )),
    }
}

/// Revoke the refresh-token family for the current session.
pub async fn logout(
    State((pool, _)): State<(PgPool, Args)>,
    AxumJson(data): AxumJson<TokenRefreshRequest>,
) -> Result<StatusCode, NurError> {
    if let Ok(claims) = decode_refresh_jwt(&data.refresh).await
        && let Some(jti) = claims.jti
    {
        handles::revoke_refresh_family(&pool, &jti, claims.id, Timestamp::now().as_second())
            .await?;
    }

    Ok(StatusCode::NO_CONTENT)
}

fn mail_body(verification_code: &str, add_name: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
    <html lang="en">
    <head>
        <meta charset="UTF-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    </head>
    <body>
        <div style="padding: 2px 15px;">
            <div>
                <h2>Your verification code</h2>
                <p>Enter this code in the <b>{add_name}</b> verification step to finish signing in:</p>
                <p style="padding: 5px; font-size: 20px; font-weight: bold;">{verification_code}</p>
                <p>This code expires in 5 minutes. If you did not request it, you can ignore this email.</p>
                <div>
                    This message was sent automatically by <b>{add_name}</b>.
                </div>
            </div>
        </div>
    </body>
    </html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

    #[test]
    fn login_accepts_the_full_stored_identifier_length() {
        assert!(valid_login_identifier(&"é".repeat(150)));
        assert!(valid_login_identifier(&"a".repeat(255)));
        assert!(valid_login_identifier(&"😀".repeat(255)));
        assert!(!valid_login_identifier(""));
        assert!(!valid_login_identifier(&"a".repeat(1021)));
    }

    static TEST_JWT_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    async fn with_test_jwt_secret<T>(secret: &str, f: impl std::future::Future<Output = T>) -> T {
        let _guard = TEST_JWT_LOCK.lock().await;
        let prev = CONFIG.read().await.clone();
        {
            let mut cfg = CONFIG.write().await;
            cfg.jwt_secret = secret.to_string();
        }

        let result = f.await;

        {
            let mut cfg = CONFIG.write().await;
            *cfg = prev;
        }

        result
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn verification_uses_current_role_and_access_is_revoked_after_password_change(
        pool: PgPool,
    ) {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO auth_users (email, username, first_name, last_name, password, role_id)
             VALUES ('test@example.org', 'tester', 'Test', 'User', 'fixture-hash', 1) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let password_fingerprint = Sha256::digest(b"fixture-hash").into();
        sqlx::query("UPDATE auth_users SET role_id = 3 WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();

        with_test_jwt_secret("test-session-secret", async {
            let tokens =
                issue_token_pair(&pool, id, &password_fingerprint, Some("test@example.org"))
                    .await
                    .unwrap();
            let mut request = axum::extract::Request::builder()
                .header("authorization", format!("Bearer {}", tokens.access))
                .extension(pool.clone())
                .body(axum::body::Body::empty())
                .unwrap();
            let roles = crate::extract(&mut request).await.unwrap();
            assert!(roles.contains(&Role::User));
            assert!(!roles.contains(&Role::Admin));

            handles::set_password(&pool, id, "new-password".into())
                .await
                .unwrap();
            assert!(crate::extract(&mut request).await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn access_claims_have_the_configured_lifetime() {
        let now = Timestamp::now().as_second();
        let claims = Claims::access(42, Role::Admin);
        let expected = *ACCESS_LIFETIME_MINUTES * 60;

        assert_eq!(claims.token_type, TokenType::Access);
        assert!(claims.jti.is_none());
        assert!((claims.exp - claims.iat - expected).abs() <= 1);
        assert!(claims.iat >= now);
    }

    #[tokio::test]
    async fn jwt_encode_decode_roundtrip() {
        with_test_jwt_secret("test-secret", async {
            let claims = Claims::access(7, Role::Author);
            let token = encode_jwt(claims.clone()).await.expect("encode ok");
            let decoded = decode_jwt(&token).await.expect("decode ok");

            assert_eq!(decoded.id, claims.id);
            assert_eq!(decoded.role, claims.role);
            assert_eq!(decoded.exp, claims.exp);
        })
        .await;
    }

    #[tokio::test]
    async fn access_and_refresh_tokens_are_not_interchangeable() {
        with_test_jwt_secret("test-secret", async {
            let access = encode_jwt(Claims::access(7, Role::Author))
                .await
                .expect("encode access");
            let refresh = encode_jwt(Claims::refresh(7, Role::Author, Uuid::new_v4().to_string()))
                .await
                .expect("encode refresh");

            assert!(decode_jwt(&access).await.is_ok());
            assert!(decode_refresh_jwt(&refresh).await.is_ok());
            assert!(decode_jwt(&refresh).await.is_err());
            assert!(decode_refresh_jwt(&access).await.is_err());
        })
        .await;
    }

    #[test]
    fn mail_body_includes_code_and_branding() {
        let code = "1234567";
        let body = mail_body(code, "NUR CMS");

        assert!(body.contains(code));
        assert!(body.contains("NUR CMS"));
        assert!(body.contains("expires in 5 minutes"));
    }

    #[test]
    fn mail_body_different_codes() {
        let codes = vec!["1234567", "9999999", "0000000"];

        for code in codes {
            let body = mail_body(code, "NUR CMS");
            assert!(body.contains(code), "Code {} should be in mail body", code);
        }
    }

    #[test]
    fn email_two_factor_requires_complete_mail_configuration() {
        let mut config = Configuration::default();
        assert!(!email_two_factor_is_configured(&config));

        config.mail_smtp = Some("smtp.example.org".into());
        config.mail_user = Some("noreply@example.org".into());
        config.mail_password = Some("secret".into());
        assert!(email_two_factor_is_configured(&config));

        config.mail_password = Some("  ".into());
        assert!(!email_two_factor_is_configured(&config));
    }

    #[test]
    fn email_two_factor_requires_valid_mailboxes() {
        assert!(is_valid_mailbox("noreply@example.org"));
        assert!(is_valid_mailbox("Nur CMS <noreply@example.org>"));
        assert!(!is_valid_mailbox("not an email address"));
        assert!(!is_valid_mailbox("noreply@"));
    }

    #[tokio::test]
    async fn access_claims_preserve_roles() {
        let user_id = 123;

        let admin_claims = Claims::access(user_id, Role::Admin);
        let author_claims = Claims::access(user_id, Role::Author);

        assert_eq!(admin_claims.id, user_id);
        assert_eq!(admin_claims.role, Role::Admin);
        assert_eq!(author_claims.id, user_id);
        assert_eq!(author_claims.role, Role::Author);
    }

    #[tokio::test]
    async fn jwt_different_users_produce_different_tokens() {
        with_test_jwt_secret("test-secret", async {
            let claims1 = Claims::access(1, Role::Admin);
            let claims2 = Claims::access(2, Role::Admin);

            let token1 = encode_jwt(claims1).await.expect("encode ok");
            let token2 = encode_jwt(claims2).await.expect("encode ok");

            assert_ne!(
                token1, token2,
                "Different user IDs should produce different tokens"
            );

            let decoded1 = decode_jwt(&token1).await.expect("decode ok");
            let decoded2 = decode_jwt(&token2).await.expect("decode ok");

            assert_eq!(decoded1.id, 1);
            assert_eq!(decoded2.id, 2);
        })
        .await;
    }

    #[tokio::test]
    async fn jwt_invalid_token_fails_decode() {
        with_test_jwt_secret("test-secret", async {
            let invalid_token = "invalid.token.here";
            let result = decode_jwt(invalid_token).await;

            assert!(result.is_err(), "Invalid token should fail to decode");
        })
        .await;
    }

    #[tokio::test]
    async fn jwt_tampered_token_fails_decode() {
        with_test_jwt_secret("test-secret", async {
            let claims = Claims::access(1, Role::Admin);
            let token = encode_jwt(claims).await.expect("encode ok");

            // Try to decode with different secret
            let decoding_key = DecodingKey::from_secret(b"wrong-secret").expect("nonempty secret");
            let result =
                jsonwebtoken::decode::<Claims>(&token, &decoding_key, &Validation::default());

            assert!(result.is_err(), "Token with wrong secret should fail");
        })
        .await;
    }

    #[tokio::test]
    async fn verification_code_struct_creation() {
        let now = Timestamp::now();
        let code = VerificationCode {
            code: "1234567".to_string(),
            user_id: 42,
            email: "user@example.org".into(),
            created_at: now,
            failed_attempts: 0,
            password_fingerprint: [0; 32],
        };

        assert_eq!(code.code, "1234567");
        assert_eq!(code.user_id, 42);
        assert_eq!(code.email, "user@example.org");
        assert_eq!(code.created_at, now);
        assert_eq!(code.failed_attempts, 0);
    }

    #[tokio::test]
    async fn verification_code_expiry_check_fresh() {
        let now = Timestamp::now();
        let code = VerificationCode {
            code: "1234567".to_string(),
            user_id: 42,
            email: "user@example.org".into(),
            created_at: now,
            failed_attempts: 0,
            password_fingerprint: [0; 32],
        };

        let elapsed = Timestamp::now() - code.created_at;
        assert!(elapsed.as_mins() <= 5, "Fresh code should not be expired");
    }

    #[tokio::test]
    async fn verification_code_expires_after_5_minutes() {
        let far_past = Timestamp::now() - SignedDuration::from_mins(6);
        let code = VerificationCode {
            code: "1234567".to_string(),
            user_id: 42,
            email: "user@example.org".into(),
            created_at: far_past,
            failed_attempts: 0,
            password_fingerprint: [0; 32],
        };

        let elapsed = Timestamp::now() - code.created_at;
        assert!(
            elapsed >= SignedDuration::from_mins(5),
            "Code older than 5 minutes should be expired"
        );
    }

    #[tokio::test]
    async fn credentials_struct_creation() {
        let creds = Credentials {
            username: "testuser".to_string(),
            password: "testpass".to_string(),
        };

        assert_eq!(creds.username, "testuser");
        assert_eq!(creds.password, "testpass");
    }

    #[tokio::test]
    async fn verify_request_struct_creation() {
        let req = VerifyRequest {
            username: "testuser".to_string(),
            code: "1234567".to_string(),
        };

        assert_eq!(req.username, "testuser");
        assert_eq!(req.code, "1234567");
    }

    #[tokio::test]
    async fn token_refresh_request_struct_creation() {
        let req = TokenRefreshRequest {
            refresh: "refresh.token.here".to_string(),
        };

        assert_eq!(req.refresh, "refresh.token.here");
    }

    #[tokio::test]
    async fn refresh_claims_have_a_jti_and_longer_lifetime() {
        let access = Claims::access(1, Role::Admin);
        let refresh = Claims::refresh(1, Role::Admin, Uuid::new_v4().to_string());

        assert_eq!(refresh.token_type, TokenType::Refresh);
        assert!(refresh.jti.is_some());
        assert_eq!(refresh.exp - refresh.iat, *REFRESH_LIFETIME * 24 * 60 * 60);
        assert!(refresh.exp > access.exp);
    }

    #[tokio::test]
    async fn jwt_encode_decode_preserves_all_fields() {
        with_test_jwt_secret("test-secret", async {
            let original_id = 999;
            let original_role = Role::Author;
            let claims = Claims::access(original_id, original_role.clone());
            let original_exp = claims.exp;

            let token = encode_jwt(claims).await.expect("encode ok");
            let decoded = decode_jwt(&token).await.expect("decode ok");

            assert_eq!(decoded.id, original_id, "ID should be preserved");
            assert_eq!(decoded.role, original_role, "Role should be preserved");
            assert_eq!(
                decoded.exp, original_exp,
                "Expiration should be preserved exactly"
            );
        })
        .await;
    }
}
