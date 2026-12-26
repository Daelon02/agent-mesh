use super::{now_ms, MeshOrchestrator, OrchestratorEvent};
use core_domain::*;
use uuid::Uuid;

const MEMORY_BYTES: usize = 6000;

impl MeshOrchestrator {
    pub async fn list_project_memory(
        &self,
        workspace: WorkspaceId,
    ) -> AppResult<Vec<ProjectMemoryEntry>> {
        self.repo.list_project_memory(workspace).await
    }

    pub async fn save_project_memory(&self, entry: &ProjectMemoryEntry) -> AppResult<()> {
        entry.validate()?;
        self.repo.save_project_memory(entry).await?;
        self.emit(OrchestratorEvent::ProjectMemoryChanged {
            workspace_id: entry.workspace_id,
        });
        Ok(())
    }

    pub async fn delete_project_memory(&self, id: ProjectMemoryId) -> AppResult<()> {
        let workspace_id = self.repo.delete_project_memory(id).await?;
        self.emit(OrchestratorEvent::ProjectMemoryChanged { workspace_id });
        Ok(())
    }

    pub async fn pin_message_as_decision(
        &self,
        workspace_id: WorkspaceId,
        message_id: MessageId,
        kind: MemoryKind,
        title: &str,
    ) -> AppResult<ProjectMemoryEntry> {
        let msg = self.repo.get_message(message_id).await?;
        if contains_credentials(&msg.content) {
            return Err(AppError::Validation(
                "Invalid memory entry or inline credentials".into(),
            ));
        }
        let now = now_ms()?;
        let entry = ProjectMemoryEntry {
            id: ProjectMemoryId(Uuid::now_v7()),
            workspace_id,
            kind,
            title: title.trim().into(),
            content: msg.content.split_whitespace().collect::<Vec<_>>().join(" "),
            source_message_id: Some(message_id),
            created_at: now,
            updated_at: now,
        };
        self.save_project_memory(&entry).await?;
        Ok(entry)
    }

    pub(super) async fn memory_prefix(&self, workspace: WorkspaceId) -> AppResult<String> {
        let mut entries = self.list_project_memory(workspace).await?;
        entries.sort_unstable_by_key(|e| (e.kind, e.created_at, e.id.0));
        let mut block = String::new();
        for entry in entries {
            entry.validate()?;
            if block.is_empty() {
                block.push_str("## Project Memory");
            }
            let heading = format!("\n- [{:?}] {}: ", entry.kind, entry.title);
            let remaining = MEMORY_BYTES.saturating_sub(block.len() + heading.len());
            if remaining < 8 {
                break;
            }
            block.push_str(&heading);
            if entry.content.len() > remaining {
                block.push_str(&entry.content[..entry.content.floor_char_boundary(remaining - 3)]);
                block.push('…');
                break;
            }
            block.push_str(&entry.content);
        }
        Ok(block)
    }
}
