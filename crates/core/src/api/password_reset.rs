use axum::{
    Json,
    extract::{Extension, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use hmac::{Hmac, KeyInit, Mac};
use lettre::message::Mailbox;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tracing::warn;
use uuid::Uuid;

use crate::{
    CMS_CONFIG, CONFIG,
    api::auth::{VERIFICATION_CODES, email_two_factor_is_configured, valid_login_identifier},
    config::settings,
    db::{
        handles::{MAX_AUTH_PASSWORD_BYTES, hash_new_password, replace_password_on},
        models::{AuthUserMeta, Configuration, MailTarget},
    },
    mail::{
        client::{Msg, message_with_retry},
        queue::PASSWORD_RESET_TARGET,
        service::PluginMailError,
    },
    utils::{cmd_args::Args, errors::NurError, public_url::configured_public_url},
};

#[derive(Deserialize)]
pub(crate) struct ResetRequest {
    login: String,
}

#[derive(Deserialize)]
pub(crate) struct ResetConfirmation {
    token: String,
    password: String,
}

type AuthState = (PgPool, Args);

const SIGN_OUT_HEADER: &str = "x-password-reset-sign-out";

pub(crate) async fn request(
    State((pool, _)): State<AuthState>,
    Json(input): Json<ResetRequest>,
) -> Result<StatusCode, NurError> {
    if !settings().authentication.password_reset_enabled {
        return Err(NurError::NotFound);
    }

    let login = input.login.trim();
    if !valid_login_identifier(login) {
        return Err(NurError::BadRequest("Invalid login identifier.".into()));
    }

    let config = CONFIG.read().await.clone();
    if let Err(reason) = reset_mail_url(&config) {
        warn!(reason, "Password reset is unavailable");
        return Err(NurError::ServiceUnavailable(
            "Password reset is not configured.".into(),
        ));
    }

    let job_key = Uuid::new_v4().to_string();
    queue_request(&pool, login, &job_key).await?;

    Ok(StatusCode::NO_CONTENT)
}

async fn queue_request(pool: &PgPool, login: &str, job_key: &str) -> Result<(), sqlx::Error> {
    // Every identifier takes the same write path. Account lookup happens in the worker.
    sqlx::query(
        "INSERT INTO public.mail_queue (job_key, target, sender_name, reply_to, body)
         VALUES ($1, $2, '', '', encode(sha256(convert_to(lower($3), 'UTF8')), 'hex'))",
    )
    .bind(job_key)
    .bind(PASSWORD_RESET_TARGET)
    .bind(login)
    .execute(pool)
    .await?;

    Ok(())
}

fn reset_mail_url(config: &Configuration) -> Result<String, &'static str> {
    let url = configured_public_url()
        .filter(|url| !url.contains('#'))
        .ok_or("server.public_url is missing or invalid")?;
    if config.jwt_secret.is_empty() {
        return Err("JWT signing key is missing");
    }
    if !email_two_factor_is_configured(config) {
        return Err("SMTP host, username or password is missing");
    }
    if !config
        .mail_user
        .as_deref()
        .is_some_and(|sender| sender.parse::<Mailbox>().is_ok())
    {
        return Err("SMTP username must be a valid sender address");
    }

    Ok(url)
}

fn reset_token(secret: &str, generation: &str, job_key: &str) -> Result<String, NurError> {
    // The queue contains a job ID. Use a distinct HMAC domain from JWT signing
    // so the worker can reconstruct the link without storing its bearer token.
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| NurError::InternalServerError)?;
    mac.update(b"nur-cms/password-reset/v2:");
    mac.update(generation.as_bytes());
    mac.update(b":");
    mac.update(job_key.as_bytes());
    Ok(mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub async fn deliver_queued_password_reset(
    pool: &PgPool,
    job_key: &str,
) -> Result<(), PluginMailError> {
    if !settings().authentication.password_reset_enabled {
        return Err(PluginMailError::InvalidMessage);
    }

    let config = CONFIG.read().await.clone();
    let public_url = reset_mail_url(&config).map_err(|reason| {
        warn!(reason, "Password reset email delivery is unavailable");
        PluginMailError::DeliveryFailed
    })?;
    let (secret, generation): (String, String) = sqlx::query_as(
        "SELECT jwt_secret, password_reset_generation::text FROM configuration WHERE id = 1",
    )
    .fetch_one(pool)
    .await
    .map_err(|_| PluginMailError::DeliveryFailed)?;
    let token =
        reset_token(&secret, &generation, job_key).map_err(|_| PluginMailError::DeliveryFailed)?;
    let digest = Sha256::digest(token.as_bytes());
    reserve(pool, job_key, digest.as_slice(), &generation)
        .await
        .map_err(|_| PluginMailError::DeliveryFailed)?;
    let Some(email) = queued_recipient(pool, job_key, digest.as_slice())
        .await
        .map_err(|_| PluginMailError::DeliveryFailed)?
    else {
        return Ok(());
    };
    if email.parse::<Mailbox>().is_err() {
        return Err(PluginMailError::InvalidMessage);
    }

    let german = CMS_CONFIG.read().await.admin_language.as_deref() == Some("de");
    let (subject, instructions) = if german {
        (
            "Passwort zurücksetzen",
            "Über diesen Link kannst du dein Passwort innerhalb von 30 Minuten zurücksetzen. Falls du das nicht angefordert hast, ignoriere diese E-Mail.",
        )
    } else {
        (
            "Reset your password",
            "Use this link within 30 minutes to reset your password. If you did not request this, ignore this email.",
        )
    };
    message_with_retry(Msg::new(
        config.mail_user.unwrap_or_default(),
        "NUR CMS".into(),
        Some(subject.into()),
        format!("{instructions}\n\n{public_url}/admin/reset-password#{token}"),
        MailTarget::new(email, false),
    ))
    .await
}

async fn queued_recipient(
    pool: &PgPool,
    job_key: &str,
    digest: &[u8],
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT u.email FROM auth_password_resets r JOIN auth_users u ON u.id = r.user_id
         WHERE r.mail_job_key = $1 AND r.token_hash = $2
           AND r.key_generation = (SELECT password_reset_generation FROM configuration WHERE id = 1)
           AND r.expires_at > now() AND r.account_updated_at = u.updated_at",
    )
    .bind(job_key)
    .bind(digest)
    .fetch_optional(pool)
    .await
}

async fn reserve(
    pool: &PgPool,
    job_key: &str,
    digest: &[u8],
    generation: &str,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT password_reset_generation::text FROM configuration WHERE id = 1 FOR SHARE",
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if current.as_deref() != Some(generation) {
        return Ok(());
    }

    let pending: bool = sqlx::query_scalar(
        "SELECT body <> '' FROM public.mail_queue WHERE source = 'cms' AND job_key = $1 FOR UPDATE",
    )
    .bind(job_key)
    .fetch_optional(&mut *transaction)
    .await?
    .unwrap_or(false);
    if !pending {
        return Ok(());
    }

    let account: Option<i32> = sqlx::query_scalar(
        "SELECT u.id FROM auth_users u JOIN public.mail_queue q ON q.source = 'cms' AND q.job_key = $1
         WHERE q.created_at > statement_timestamp() - interval '30 minutes'
           AND u.updated_at <= q.created_at
           AND (sha256(convert_to(lower(u.username), 'UTF8')) = decode(q.body, 'hex')
             OR sha256(convert_to(lower(u.email), 'UTF8')) = decode(q.body, 'hex'))
         ORDER BY u.id LIMIT 1 FOR UPDATE OF u",
    )
    .bind(job_key)
    .fetch_optional(&mut *transaction)
    .await?;

    if let Some(user_id) = account {
        sqlx::query(
            "DELETE FROM auth_password_resets WHERE user_id = $1 AND expires_at <= statement_timestamp()",
        )
        .bind(user_id)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO auth_password_resets (user_id, token_hash, account_updated_at, mail_job_key, key_generation, requested_at, expires_at)
             SELECT u.id, $2, u.updated_at, $3, $4::text::uuid, statement_timestamp(), q.created_at + interval '30 minutes'
             FROM auth_users u JOIN public.mail_queue q ON q.source = 'cms' AND q.job_key = $3
             WHERE u.id = $1 AND NOT EXISTS (
                 SELECT 1 FROM auth_password_resets r
                 LEFT JOIN public.mail_queue prior ON prior.source = 'cms' AND prior.job_key = r.mail_job_key
                 WHERE r.user_id = $1 AND r.key_generation = $4::text::uuid
                   AND r.requested_at > statement_timestamp() - interval '2 minutes'
                   AND prior.state IS DISTINCT FROM 'failed'
             )",
        )
        .bind(user_id)
        .bind(digest)
        .bind(job_key)
        .bind(generation)
        .execute(&mut *transaction)
        .await?;
    }

    // Consume the intake exactly once. A delivery retry uses the reservation,
    // even if the account was changed and that reservation has since been deleted.
    sqlx::query("UPDATE public.mail_queue SET body = '' WHERE source = 'cms' AND job_key = $1")
        .bind(job_key)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;

    Ok(())
}

pub(crate) async fn confirm(
    State((pool, _)): State<AuthState>,
    caller: Option<Extension<AuthUserMeta>>,
    Json(input): Json<ResetConfirmation>,
) -> Result<Response, NurError> {
    if !settings().authentication.password_reset_enabled {
        return Err(NurError::NotFound);
    }

    if input.password.is_empty() || input.password.len() > MAX_AUTH_PASSWORD_BYTES {
        return Err(NurError::BadRequest(
            "Password must be 1–1024 bytes long.".into(),
        ));
    }
    if input.token.len() != 64 || !input.token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid_link());
    }

    let digest = Sha256::digest(input.token.as_bytes());
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM auth_password_resets r JOIN auth_users u ON u.id = r.user_id
         WHERE r.token_hash = $1 AND r.expires_at > now() AND r.account_updated_at = u.updated_at
           AND r.key_generation = (SELECT password_reset_generation FROM configuration WHERE id = 1))",
    )
    .bind(digest.as_slice())
    .fetch_one(&pool)
    .await?;
    if !valid {
        return Err(invalid_link());
    }

    let password = hash_new_password(input.password).await?;

    let user_id = reset(&pool, digest.as_slice(), &password)
        .await?
        .ok_or_else(invalid_link)?;
    VERIFICATION_CODES
        .lock()
        .await
        .retain(|_, entry| entry.user_id != user_id);

    Ok(confirmation_response(
        user_id,
        caller.map(|Extension(user)| user.id),
    ))
}

fn confirmation_response(user_id: i32, caller_id: Option<i32>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    if caller_id == Some(user_id) {
        response
            .headers_mut()
            .insert(SIGN_OUT_HEADER, HeaderValue::from_static("1"));
    }
    response
}

fn invalid_link() -> NurError {
    NurError::BadRequest("The password reset link is invalid or expired.".into())
}

async fn reset(pool: &PgPool, digest: &[u8], password: &str) -> Result<Option<i32>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let generation: Option<String> = sqlx::query_scalar(
        "SELECT password_reset_generation::text FROM configuration WHERE id = 1 FOR SHARE",
    )
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(generation) = generation else {
        return Ok(None);
    };
    let user_id: Option<i32> = sqlx::query_scalar(
        "SELECT u.id FROM auth_users u JOIN auth_password_resets r ON r.user_id = u.id
         WHERE r.token_hash = $1 AND r.key_generation = $2::text::uuid FOR UPDATE OF u",
    )
    .bind(digest)
    .bind(&generation)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(user_id) = user_id else {
        return Ok(None);
    };
    let consumed = sqlx::query(
        "DELETE FROM auth_password_resets r USING auth_users u
         WHERE r.user_id = $1 AND u.id = r.user_id AND r.token_hash = $2
           AND r.expires_at > clock_timestamp() AND r.account_updated_at = u.updated_at",
    )
    .bind(user_id)
    .bind(digest)
    .execute(&mut *transaction)
    .await?;
    if consumed.rows_affected() != 1 {
        return Ok(None);
    }

    if !replace_password_on(&mut transaction, user_id, password).await? {
        return Ok(None);
    }
    transaction.commit().await?;

    Ok(Some(user_id))
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};
    use sqlx::PgPool;
    use uuid::Uuid;

    use super::{
        SIGN_OUT_HEADER, confirmation_response, queue_request, queued_recipient, reserve, reset,
        reset_token,
    };
    use crate::{
        db::handles::{insert_refresh_token, select_configuration},
        mail::queue::PASSWORD_RESET_TARGET,
        utils::errors::NurError,
    };

    const MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

    #[test]
    fn confirmation_signs_out_only_the_matching_session() {
        assert_eq!(
            confirmation_response(42, Some(42)).headers()[SIGN_OUT_HEADER],
            "1"
        );
        assert!(
            !confirmation_response(42, Some(7))
                .headers()
                .contains_key(SIGN_OUT_HEADER)
        );
        assert!(
            !confirmation_response(42, None)
                .headers()
                .contains_key(SIGN_OUT_HEADER)
        );
    }

    async fn generation(pool: &PgPool) -> String {
        select_configuration(pool).await.unwrap();
        sqlx::query_scalar("SELECT password_reset_generation::text FROM configuration WHERE id = 1")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn queue_intake_is_uniform_and_rotation_retires_issued_links(pool: PgPool) {
        sqlx::query(
            "INSERT INTO auth_users (email, username, first_name, last_name, password)
             VALUES ('test@example.org', 'tester', 'Test', 'User', 'old-hash')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let key_generation = generation(&pool).await;
        let secret = select_configuration(&pool).await.unwrap().jwt_secret;
        let job_key = "first-job";
        let token = reset_token(&secret, &key_generation, job_key).unwrap();
        let digest = Sha256::digest(token.as_bytes());
        queue_request(&pool, "TeStEr", job_key).await.unwrap();
        queue_request(&pool, "unknown", "unknown-job")
            .await
            .unwrap();
        let intake: Vec<(String, i32, bool)> = sqlx::query_as(
            "SELECT target, length(body), sender_name = '' AND reply_to = ''
             FROM public.mail_queue WHERE source = 'cms' ORDER BY job_key",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(intake, vec![(PASSWORD_RESET_TARGET.into(), 64, true); 2]);
        reserve(&pool, "unknown-job", &[3; 32], &key_generation)
            .await
            .unwrap();
        assert!(
            queued_recipient(&pool, "unknown-job", &[3; 32])
                .await
                .unwrap()
                .is_none()
        );

        reserve(&pool, job_key, digest.as_slice(), &key_generation)
            .await
            .unwrap();
        let body: String = sqlx::query_scalar(
            "SELECT body FROM public.mail_queue WHERE source = 'cms' AND job_key = $1",
        )
        .bind(job_key)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(body.is_empty());
        assert_eq!(
            queued_recipient(&pool, job_key, digest.as_slice())
                .await
                .unwrap()
                .as_deref(),
            Some("test@example.org")
        );

        sqlx::query("UPDATE configuration SET jwt_secret = 'new-test-key' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE configuration SET jwt_secret = $1 WHERE id = 1")
            .bind(secret)
            .execute(&pool)
            .await
            .unwrap();
        assert_ne!(generation(&pool).await, key_generation);
        assert!(
            queued_recipient(&pool, job_key, digest.as_slice())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            reset(&pool, digest.as_slice(), "new-hash")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[sqlx::test(migrator = "MIGRATOR")]
    async fn reset_consumes_link_once_and_invalidates_old_credentials(pool: PgPool) {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO auth_users (email, username, first_name, last_name, password)
             VALUES ('test@example.org', 'tester', 'Test', 'User', 'old-hash') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .expect("test user");
        let old_fingerprint = Sha256::digest(b"old-hash").into();
        let jti = Uuid::new_v4().to_string();
        insert_refresh_token(&pool, &jti, id, &old_fingerprint, None, 200, 100)
            .await
            .expect("existing session");

        let key_generation = generation(&pool).await;
        let token = [1; 32];
        queue_request(&pool, "TESTER", "first").await.unwrap();
        reserve(&pool, "first", &token, &key_generation)
            .await
            .unwrap();
        assert!(
            queued_recipient(&pool, "first", &token)
                .await
                .unwrap()
                .is_some()
        );

        let newer = [2; 32];
        queue_request(&pool, "test@example.org", "blocked")
            .await
            .unwrap();
        reserve(&pool, "blocked", &newer, &key_generation)
            .await
            .unwrap();
        assert!(
            queued_recipient(&pool, "blocked", &newer)
                .await
                .unwrap()
                .is_none()
        );

        sqlx::query("UPDATE auth_password_resets SET expires_at = now() WHERE user_id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(reset(&pool, &token, "new-hash").await.unwrap(), None);
        sqlx::query("UPDATE auth_password_resets SET expires_at = now() + interval '30 minutes' WHERE user_id = $1")
            .bind(id).execute(&pool).await.unwrap();

        sqlx::query("UPDATE public.mail_queue SET state = 'failed' WHERE source = 'cms' AND job_key = 'first'")
            .execute(&pool).await.unwrap();
        queue_request(&pool, "tester", "second").await.unwrap();
        reserve(&pool, "second", &newer, &key_generation)
            .await
            .unwrap();

        let valid_links: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM auth_password_resets WHERE user_id = $1 AND expires_at > now()",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(valid_links, 2);

        let (first, second) = tokio::join!(
            reset(&pool, &token, "new-hash"),
            reset(&pool, &newer, "new-hash"),
        );
        assert_eq!(
            usize::from(first.unwrap() == Some(id)) + usize::from(second.unwrap() == Some(id)),
            1
        );

        assert_eq!(reset(&pool, &token, "another-hash").await.unwrap(), None);
        assert_eq!(reset(&pool, &newer, "another-hash").await.unwrap(), None);

        let stored: String = sqlx::query_scalar("SELECT password FROM auth_users WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored, "new-hash");
        let sessions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM auth_refresh_tokens WHERE user_id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sessions, 0);
        let fresh_jti = Uuid::new_v4().to_string();
        assert!(matches!(
            insert_refresh_token(&pool, &fresh_jti, id, &old_fingerprint, None, 200, 100).await,
            Err(NurError::Unauthorized)
        ));
    }
}
