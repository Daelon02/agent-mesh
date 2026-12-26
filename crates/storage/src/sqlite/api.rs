use super::{changed, db, encode, tag, SqliteRepository};
use async_trait::async_trait;
use core_domain::{
    ApiServiceConfig, ApiServiceId, AppError, AppResult, AuthChannel, ModelDescriptor, NodeTarget,
};
use core_domain::{ApiSpending, ApiUsage, ChatId, MessageId};
use sqlx::{sqlite::SqliteRow, Row};
use std::collections::HashMap;
use uuid::Uuid;

#[async_trait]
pub trait ApiServiceRepository: Send + Sync {
    async fn api_spend_since(&self, since_ms: i64) -> AppResult<u64>;
    async fn api_chat_spend(&self, chat_id: ChatId) -> AppResult<u64>;
    async fn record_gate_usage(
        &self,
        chat: ChatId,
        at: i64,
        service: ApiServiceId,
        usage: ApiUsage,
        reply: MessageId,
        attempt: u8,
    ) -> AppResult<()>;
    async fn chat_usage(&self, chat: ChatId) -> AppResult<HashMap<MessageId, ApiUsage>>;
    async fn record_compaction_usage(
        &self,
        chat: ChatId,
        at: i64,
        service: ApiServiceId,
        usage: ApiUsage,
    ) -> AppResult<()>;
    async fn api_spending(&self) -> AppResult<HashMap<ApiServiceId, ApiSpending>>;
    async fn save_api_service(&self, service: &ApiServiceConfig) -> AppResult<()>;
    async fn get_api_service(&self, id: ApiServiceId) -> AppResult<ApiServiceConfig>;
    async fn list_api_services(&self) -> AppResult<Vec<ApiServiceConfig>>;
    async fn delete_api_service(&self, id: ApiServiceId) -> AppResult<()>;
    async fn cache_api_models(
        &self,
        service: &ApiServiceConfig,
        models: &[ModelDescriptor],
        at: i64,
    ) -> AppResult<()>;
    async fn api_models(&self, service: &ApiServiceConfig) -> AppResult<Vec<ModelDescriptor>>;
}

fn decode((id, json): (String, String)) -> AppResult<ApiServiceConfig> {
    let invalid = || AppError::Storage("Invalid API service record".into());
    let service: ApiServiceConfig = serde_json::from_str(&json).map_err(|_| invalid())?;
    if service.id.to_string() != id {
        return Err(invalid());
    }
    service.validate()?;
    Ok(service)
}

#[async_trait]
impl ApiServiceRepository for SqliteRepository {
    async fn api_spend_since(&self, since_ms: i64) -> AppResult<u64> {
        sqlx::query_scalar("SELECT COALESCE(SUM(cost_nanos),0) FROM api_usage WHERE created_at>=?")
            .bind(since_ms)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    async fn api_chat_spend(&self, chat_id: ChatId) -> AppResult<u64> {
        sqlx::query_scalar("SELECT COALESCE(SUM(cost_nanos),0) FROM api_usage WHERE chat_id=?")
            .bind(chat_id.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    async fn record_gate_usage(
        &self,
        chat: ChatId,
        at: i64,
        service: ApiServiceId,
        usage: ApiUsage,
        reply: MessageId,
        attempt: u8,
    ) -> AppResult<()> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let receipt = if attempt == 0 {
            Receipt::Reply(reply)
        } else {
            Receipt::Retry(reply)
        };
        insert_usage(&mut conn, receipt, service, usage, chat, at).await
    }
    async fn chat_usage(&self, chat: ChatId) -> AppResult<HashMap<MessageId, ApiUsage>> {
        let rows=sqlx::query("SELECT u.*, m.id AS reply_id FROM api_usage u JOIN messages m ON m.id=COALESCE(u.retry_for,u.message_id) WHERE u.chat_id=? AND m.chat_id=u.chat_id").bind(chat.to_string()).fetch_all(&self.pool).await.map_err(db)?;
        let mut map = HashMap::<_, ApiUsage>::new();
        for row in rows {
            map.entry(MessageId(id(&row, "reply_id")?))
                .or_default()
                .add_round(usage(&row)?);
        }
        Ok(map)
    }
    async fn record_compaction_usage(
        &self,
        chat: ChatId,
        at: i64,
        service: ApiServiceId,
        usage: ApiUsage,
    ) -> AppResult<()> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        insert_usage(&mut conn, Receipt::Summary, service, usage, chat, at).await
    }
    async fn api_spending(&self) -> AppResult<HashMap<ApiServiceId, ApiSpending>> {
        sqlx::query(
            "SELECT service_id, SUM(purpose='reply' AND retry_for IS NULL) replies, SUM(input_tokens) input_tokens,
            SUM(output_tokens) output_tokens, SUM(cached_tokens) cached_tokens,
            SUM(cost_nanos) cost_nanos, SUM(requests) requests, SUM(reported) reported,
            SUM(priced) priced FROM api_usage GROUP BY service_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|row| {
            Ok((
                ApiServiceId(id(row, "service_id")?),
                ApiSpending {
                    replies: row.try_get("replies").map_err(db)?,
                    usage: usage(row)?,
                },
            ))
        })
        .collect()
    }
    async fn save_api_service(&self, service: &ApiServiceConfig) -> AppResult<()> {
        service.validate()?;
        sqlx::query(
            "INSERT INTO api_services(id,name,vendor,config_json) VALUES(?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,vendor=excluded.vendor,
             config_json=excluded.config_json",
        )
        .bind(service.id.to_string())
        .bind(&service.name)
        .bind(tag(service.vendor)?)
        .bind(encode(service)?)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }
    async fn get_api_service(&self, id: ApiServiceId) -> AppResult<ApiServiceConfig> {
        decode(
            sqlx::query_as("SELECT id,config_json FROM api_services WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
        )
    }
    async fn list_api_services(&self) -> AppResult<Vec<ApiServiceConfig>> {
        sqlx::query_as("SELECT id,config_json FROM api_services ORDER BY name,id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .into_iter()
            .map(decode)
            .collect()
    }
    async fn delete_api_service(&self, id: ApiServiceId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM api_services WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "API service",
        )
    }
    async fn cache_api_models(
        &self,
        service: &ApiServiceConfig,
        models: &[ModelDescriptor],
        at: i64,
    ) -> AppResult<()> {
        self.save_catalog(
            service.vendor.provider(),
            AuthChannel::ApiKey,
            Some(&service.secret_key()),
            NodeTarget::Local,
            models,
            at,
        )
        .await
    }
    async fn api_models(&self, service: &ApiServiceConfig) -> AppResult<Vec<ModelDescriptor>> {
        self.read_catalog(
            service.vendor.provider(),
            AuthChannel::ApiKey,
            Some(&service.secret_key()),
            NodeTarget::Local,
        )
        .await
    }
}
fn id(row: &SqliteRow, column: &str) -> AppResult<Uuid> {
    Uuid::parse_str(row.try_get(column).map_err(db)?)
        .map_err(|_| AppError::Storage("Invalid API receipt ID".into()))
}
fn usage(row: &SqliteRow) -> AppResult<ApiUsage> {
    Ok(ApiUsage {
        input_tokens: row.try_get("input_tokens").map_err(db)?,
        output_tokens: row.try_get("output_tokens").map_err(db)?,
        cached_tokens: row.try_get("cached_tokens").map_err(db)?,
        cost_nanos: row.try_get("cost_nanos").map_err(db)?,
        requests: row.try_get("requests").map_err(db)?,
        reported: row.try_get("reported").map_err(db)?,
        priced: row.try_get("priced").map_err(db)?,
    })
}
pub(super) enum Receipt {
    Reply(MessageId),
    Retry(MessageId),
    Summary,
}
pub(super) async fn insert_usage(
    conn: &mut sqlx::SqliteConnection,
    receipt: Receipt,
    service: ApiServiceId,
    u: ApiUsage,
    chat: ChatId,
    at: i64,
) -> AppResult<()> {
    let (message, purpose, retry) = match receipt {
        Receipt::Reply(id) => (id.0, "reply", None),
        Receipt::Retry(id) => (Uuid::now_v7(), "reply", Some(id.to_string())),
        Receipt::Summary => (Uuid::now_v7(), "summary", None),
    };
    let number = |n| i64::try_from(n).map_err(|_| AppError::Storage("Invalid API usage".into()));
    sqlx::query(
        "INSERT INTO api_usage(message_id,service_id,input_tokens,output_tokens,
                 cached_tokens,cost_nanos,requests,reported,priced,purpose,chat_id,created_at,retry_for) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(message.to_string())
    .bind(service.to_string())
    .bind(number(u.input_tokens)?)
    .bind(number(u.output_tokens)?)
    .bind(number(u.cached_tokens)?)
    .bind(number(u.cost_nanos)?)
    .bind(number(u.requests)?)
    .bind(number(u.reported)?)
    .bind(number(u.priced)?)
    .bind(purpose).bind(chat.to_string()).bind(at).bind(retry)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}
