use sqlx::{Row, postgres::PgPool};

use crate::{db::models::Role, utils::errors::NurError};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshRotation {
    Rotated(i64),
    Invalid,
    Reused,
}

pub async fn insert_refresh_token(
    pool: &PgPool,
    jti: &str,
    user_id: i32,
    password_fingerprint: &[u8; 32],
    verification_email: Option<&str>,
    expires_at: i64,
    now: i64,
) -> Result<(Role, i64), NurError> {
    let mut transaction = pool.begin().await?;
    // Serialize password resets with refresh token issuance, including 2FA
    // verifications issued on a different CMS instance.
    let account: Option<(String, i64)> = sqlx::query_as(
        "SELECT r.name, u.session_version FROM auth_users u JOIN auth_roles r ON r.id = u.role_id
         WHERE u.id = $1 AND sha256(convert_to(u.password, 'UTF8')) = $2
           AND ($3::text IS NULL OR u.email = $3) FOR UPDATE OF u",
    )
    .bind(user_id)
    .bind(password_fingerprint.as_slice())
    .bind(verification_email)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((role, session_version)) = account else {
        return Err(NurError::Unauthorized);
    };

    sqlx::query("DELETE FROM auth_refresh_tokens WHERE expires_at <= $1")
        .bind(now)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO auth_refresh_tokens (jti, family_id, user_id, expires_at, created_at)
         VALUES ($1::uuid, $1::uuid, $2, $3, $4)",
    )
    .bind(jti)
    .bind(user_id)
    .bind(expires_at)
    .bind(now)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok((Role::set_role(&role), session_version))
}

pub async fn rotate_refresh_token(
    pool: &PgPool,
    old_jti: &str,
    new_jti: &str,
    user_id: i32,
    expires_at: i64,
    now: i64,
) -> Result<RefreshRotation, NurError> {
    let mut transaction = pool.begin().await?;
    let session_version: Option<i64> =
        sqlx::query_scalar("SELECT session_version FROM auth_users WHERE id = $1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some(session_version) = session_version else {
        return Ok(RefreshRotation::Invalid);
    };

    sqlx::query("DELETE FROM auth_refresh_tokens WHERE expires_at <= $1")
        .bind(now)
        .execute(&mut *transaction)
        .await?;

    let token = sqlx::query(
        "SELECT family_id::text, expires_at, revoked_at
         FROM auth_refresh_tokens WHERE jti = $1::uuid AND user_id = $2 FOR UPDATE",
    )
    .bind(old_jti)
    .bind(user_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(token) = token else {
        return Ok(RefreshRotation::Invalid);
    };

    let family_id: String = token.try_get("family_id")?;
    let stored_expires_at: i64 = token.try_get("expires_at")?;
    let revoked_at: Option<i64> = token.try_get("revoked_at")?;

    if revoked_at.is_some() || stored_expires_at <= now {
        sqlx::query(
            "UPDATE auth_refresh_tokens SET revoked_at = $1
             WHERE family_id = $2::uuid AND revoked_at IS NULL",
        )
        .bind(now)
        .bind(&family_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        return Ok(RefreshRotation::Reused);
    }

    let result = sqlx::query(
        "UPDATE auth_refresh_tokens SET revoked_at = $1, replaced_by = $2::uuid
         WHERE jti = $3::uuid AND user_id = $4 AND revoked_at IS NULL AND expires_at > $1",
    )
    .bind(now)
    .bind(new_jti)
    .bind(old_jti)
    .bind(user_id)
    .execute(&mut *transaction)
    .await?;
    if result.rows_affected() != 1 {
        sqlx::query(
            "UPDATE auth_refresh_tokens SET revoked_at = $1
             WHERE family_id = $2::uuid AND revoked_at IS NULL",
        )
        .bind(now)
        .bind(&family_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        return Ok(RefreshRotation::Reused);
    }

    sqlx::query(
        "INSERT INTO auth_refresh_tokens (jti, family_id, user_id, expires_at, created_at)
         VALUES ($1::uuid, $2::uuid, $3, $4, $5)",
    )
    .bind(new_jti)
    .bind(family_id)
    .bind(user_id)
    .bind(expires_at)
    .bind(now)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(RefreshRotation::Rotated(session_version))
}

pub async fn access_session_is_current(
    pool: &PgPool,
    user_id: i32,
    session_version: i64,
    role: &Role,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM auth_users u JOIN auth_roles r ON r.id = u.role_id
         WHERE u.id = $1 AND u.session_version = $2 AND r.name = $3)",
    )
    .bind(user_id)
    .bind(session_version)
    .bind(role.to_string())
    .fetch_one(pool)
    .await
}

pub async fn revoke_refresh_family(
    pool: &PgPool,
    jti: &str,
    user_id: i32,
    now: i64,
) -> Result<(), NurError> {
    sqlx::query(
        "UPDATE auth_refresh_tokens SET revoked_at = $1
         WHERE family_id = (
             SELECT family_id FROM auth_refresh_tokens WHERE jti = $2::uuid AND user_id = $3
         ) AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(jti)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(())
}
