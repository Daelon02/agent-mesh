use super::{changed, db, encode, tag, SqliteRepository};
use async_trait::async_trait;
use core_domain::*;
use sqlx::{sqlite::SqliteRow, Row};
use uuid::Uuid;
fn decode<T: serde::de::DeserializeOwned>(data: String) -> AppResult<T> {
    serde_json::from_str(&data).map_err(|_| AppError::Storage("Invalid plugin record".into()))
}
fn parse_id(row: &SqliteRow, key: &str) -> AppResult<Uuid> {
    Uuid::parse_str(row.try_get(key).map_err(db)?)
        .map_err(|_| AppError::Storage("Invalid binding identifier".into()))
}
#[async_trait]
pub trait PluginRepository: Send + Sync {
    async fn save_mcp_server(&self, v: &McpServerConfig) -> AppResult<()>;
    async fn get_mcp_server(&self, id: McpServerId) -> AppResult<McpServerConfig>;
    async fn list_mcp_servers(&self) -> AppResult<Vec<McpServerConfig>>;
    async fn delete_mcp_server(&self, id: McpServerId) -> AppResult<()>;
    async fn save_skill(&self, v: &SkillRecord) -> AppResult<()>;
    async fn get_skill(&self, id: SkillId) -> AppResult<SkillRecord>;
    async fn list_skills(&self) -> AppResult<Vec<SkillRecord>>;
    async fn delete_skill(&self, id: SkillId) -> AppResult<()>;
    async fn save_marketplace(&self, v: &MarketplaceSource) -> AppResult<()>;
    async fn get_marketplace(&self, id: MarketplaceId) -> AppResult<MarketplaceSource>;
    async fn list_marketplaces(&self) -> AppResult<Vec<MarketplaceSource>>;
    async fn delete_marketplace(&self, id: MarketplaceId) -> AppResult<()>;
    async fn bind_mcp(&self, b: &AgentMcpBinding) -> AppResult<()>;
    async fn unbind_mcp(&self, agent: AgentId, id: McpServerId) -> AppResult<()>;
    async fn list_mcp_bindings(&self) -> AppResult<Vec<AgentMcpBinding>>;
    async fn bind_skill(&self, b: &AgentSkillBinding) -> AppResult<()>;
    async fn unbind_skill(&self, agent: AgentId, id: SkillId) -> AppResult<()>;
    async fn list_skill_bindings(&self) -> AppResult<Vec<AgentSkillBinding>>;
}
#[async_trait]
impl PluginRepository for SqliteRepository {
    async fn save_mcp_server(&self, v: &McpServerConfig) -> AppResult<()> {
        v.validate()?;
        sqlx::query("INSERT INTO mcp_servers(id,name,config_json) VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name,config_json=excluded.config_json").bind(v.id.to_string()).bind(&v.name).bind(encode(v)?).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn get_mcp_server(&self, id: McpServerId) -> AppResult<McpServerConfig> {
        decode(
            sqlx::query_scalar::<_, String>("SELECT config_json FROM mcp_servers WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
        )
    }
    async fn list_mcp_servers(&self) -> AppResult<Vec<McpServerConfig>> {
        sqlx::query_scalar::<_, String>("SELECT config_json FROM mcp_servers ORDER BY name,id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .into_iter()
            .map(decode)
            .collect()
    }
    async fn delete_mcp_server(&self, id: McpServerId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM mcp_servers WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "mcp_server",
        )
    }
    async fn save_skill(&self, v: &SkillRecord) -> AppResult<()> {
        v.validate()?;
        sqlx::query("INSERT INTO skills(id,name,config_json) VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET name=excluded.name,config_json=excluded.config_json").bind(v.id.to_string()).bind(&v.name).bind(encode(v)?).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn get_skill(&self, id: SkillId) -> AppResult<SkillRecord> {
        decode(
            sqlx::query_scalar::<_, String>("SELECT config_json FROM skills WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
        )
    }
    async fn list_skills(&self) -> AppResult<Vec<SkillRecord>> {
        sqlx::query_scalar::<_, String>("SELECT config_json FROM skills ORDER BY name,id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .into_iter()
            .map(decode)
            .collect()
    }
    async fn delete_skill(&self, id: SkillId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM skills WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "skill",
        )
    }
    async fn save_marketplace(&self, v: &MarketplaceSource) -> AppResult<()> {
        v.validate()?;
        sqlx::query("INSERT INTO plugin_marketplaces(id,owner_repo,format,config_json) VALUES(?,?,?,?) ON CONFLICT(id) DO UPDATE SET owner_repo=excluded.owner_repo,format=excluded.format,config_json=excluded.config_json").bind(v.id.to_string()).bind(&v.owner_repo).bind(tag(v.format)?).bind(encode(v)?).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn get_marketplace(&self, id: MarketplaceId) -> AppResult<MarketplaceSource> {
        decode(
            sqlx::query_scalar::<_, String>(
                "SELECT config_json FROM plugin_marketplaces WHERE id=?",
            )
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)?,
        )
    }
    async fn list_marketplaces(&self) -> AppResult<Vec<MarketplaceSource>> {
        sqlx::query_scalar::<_, String>(
            "SELECT config_json FROM plugin_marketplaces ORDER BY owner_repo,id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .into_iter()
        .map(decode)
        .collect()
    }
    async fn delete_marketplace(&self, id: MarketplaceId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM plugin_marketplaces WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "marketplace",
        )
    }
    async fn bind_mcp(&self, b: &AgentMcpBinding) -> AppResult<()> {
        sqlx::query("INSERT INTO agent_mcp_bindings(agent_id,server_id,model,policy,allowed_tools) VALUES(?,?,?,?,?) ON CONFLICT(agent_id,server_id) DO UPDATE SET model=excluded.model,policy=excluded.policy,allowed_tools=excluded.allowed_tools").bind(b.agent_id.to_string()).bind(b.server_id.to_string()).bind(b.model.as_ref().map(|m|&m.0)).bind(tag(b.policy)?).bind(b.allowed_tools.as_ref().map(encode).transpose()?).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn unbind_mcp(&self, agent: AgentId, id: McpServerId) -> AppResult<()> {
        sqlx::query("DELETE FROM agent_mcp_bindings WHERE agent_id=? AND server_id=?")
            .bind(agent.to_string())
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }
    async fn list_mcp_bindings(&self) -> AppResult<Vec<AgentMcpBinding>> {
        sqlx::query("SELECT agent_id,server_id,model,policy,allowed_tools FROM agent_mcp_bindings ORDER BY agent_id,server_id").fetch_all(&self.pool).await.map_err(db)?.iter().map(|r|Ok(AgentMcpBinding{allowed_tools:r.try_get::<Option<String>,_>("allowed_tools").map_err(db)?.map(decode).transpose()?,agent_id:AgentId(parse_id(r,"agent_id")?),server_id:McpServerId(parse_id(r,"server_id")?),model:r.try_get::<Option<String>,_>("model").map_err(db)?.map(ModelId),policy:if r.try_get::<String,_>("policy").map_err(db)?=="Auto"{McpApprovalPolicy::Auto}else{McpApprovalPolicy::AskInInbox}})).collect()
    }
    async fn bind_skill(&self, b: &AgentSkillBinding) -> AppResult<()> {
        sqlx::query("INSERT INTO agent_skill_bindings(agent_id,skill_id,model) VALUES(?,?,?) ON CONFLICT(agent_id,skill_id) DO UPDATE SET model=excluded.model").bind(b.agent_id.to_string()).bind(b.skill_id.to_string()).bind(b.model.as_ref().map(|m|&m.0)).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn unbind_skill(&self, agent: AgentId, id: SkillId) -> AppResult<()> {
        sqlx::query("DELETE FROM agent_skill_bindings WHERE agent_id=? AND skill_id=?")
            .bind(agent.to_string())
            .bind(id.to_string())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }
    async fn list_skill_bindings(&self) -> AppResult<Vec<AgentSkillBinding>> {
        sqlx::query(
            "SELECT agent_id,skill_id,model FROM agent_skill_bindings ORDER BY agent_id,skill_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|r| {
            Ok(AgentSkillBinding {
                agent_id: AgentId(parse_id(r, "agent_id")?),
                skill_id: SkillId(parse_id(r, "skill_id")?),
                model: r
                    .try_get::<Option<String>, _>("model")
                    .map_err(db)?
                    .map(ModelId),
            })
        })
        .collect()
    }
}
