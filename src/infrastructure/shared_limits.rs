//! Limits counted in PostgreSQL, so that all running copies of Waveform share them.

use std::time::Duration;

use sqlx::{PgPool, postgres::types::PgInterval};

/// Rows whose window started longer ago than this are deleted. No limit has a longer window.
const FORGET_AFTER: Duration = Duration::from_hours(1);

/// At most `most` uses of `name` in one `window`, over all copies together.
#[derive(Clone, Copy, Debug)]
pub struct Limit<'a> {
    /// What is limited; the same name shares one count.
    pub name: &'a str,
    /// Uses allowed per window.
    pub most: u32,
    /// Length of the window; it starts with the first use.
    pub window: Duration,
}

/// The counts.
#[derive(Clone, Debug)]
pub enum SharedLimits {
    /// Counted in the database every copy uses.
    Postgres(PgPool),
    /// Tests without a database.
    #[cfg(test)]
    Unlimited,
}

impl SharedLimits {
    /// Uses every limit once, or none of them when one is used up (`false`).
    ///
    /// Callers that share a limit name it last, so that two of them never wait for each other.
    ///
    /// # Errors
    ///
    /// Database failures.
    pub async fn spend(&self, limits: &[Limit<'_>]) -> Result<bool, sqlx::Error> {
        let pool = match self {
            Self::Postgres(pool) => pool,
            #[cfg(test)]
            Self::Unlimited => return Ok(true),
        };
        let mut transaction = pool.begin().await?;
        for limit in limits {
            // One statement decides and counts, so two copies can never both take the last use.
            let counted = sqlx::query("INSERT INTO waveform_shared_limits AS l (name, window_started, used) VALUES ($1, now(), 1) ON CONFLICT (name) DO UPDATE SET window_started = CASE WHEN l.window_started <= now() - $3 THEN now() ELSE l.window_started END, used = CASE WHEN l.window_started <= now() - $3 THEN 1 ELSE l.used + 1 END WHERE l.window_started <= now() - $3 OR l.used < $2")
                .bind(limit.name)
                .bind(i32::try_from(limit.most).unwrap_or(i32::MAX))
                .bind(interval(limit.window)?)
                .execute(&mut *transaction)
                .await?
                .rows_affected();
            if counted == 0 {
                transaction.rollback().await?;
                return Ok(false);
            }
        }
        transaction.commit().await?;
        Ok(true)
    }

    /// Deletes counts nobody needs any more.
    ///
    /// # Errors
    ///
    /// Database failures.
    pub async fn delete_old(&self) -> Result<u64, sqlx::Error> {
        let pool = match self {
            Self::Postgres(pool) => pool,
            #[cfg(test)]
            Self::Unlimited => return Ok(0),
        };
        Ok(
            sqlx::query("DELETE FROM waveform_shared_limits WHERE window_started < now() - $1")
                .bind(interval(FORGET_AFTER)?)
                .execute(pool)
                .await?
                .rows_affected(),
        )
    }
}

fn interval(duration: Duration) -> Result<PgInterval, sqlx::Error> {
    PgInterval::try_from(duration).map_err(sqlx::Error::Encode)
}
