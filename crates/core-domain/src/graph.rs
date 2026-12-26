use std::collections::{HashMap, HashSet};

use crate::{AgentEdge, AgentId};

/// Adding source → target closes a cycle exactly when target already reaches source.
/// Include all projects' edges. Iterative DFS takes O(V + E) time and space.
pub fn would_create_cycle(edges: &[AgentEdge], source: AgentId, target: AgentId) -> bool {
    would_create_cycle_from_pairs(
        edges
            .iter()
            .map(|edge| (edge.source_agent_id, edge.target_agent_id)),
        source,
        target,
    )
}

/// Also accepts a projection of the graph without templates or routing settings.
pub fn would_create_cycle_from_pairs(
    links: impl IntoIterator<Item = (AgentId, AgentId)>,
    source: AgentId,
    target: AgentId,
) -> bool {
    if source == target {
        return true;
    }

    let mut outgoing = HashMap::<AgentId, Vec<AgentId>>::new();
    for (from, to) in links {
        outgoing.entry(from).or_default().push(to);
    }

    let mut visited = HashSet::from([target]);
    let mut stack = vec![target];
    while let Some(agent) = stack.pop() {
        let Some(neighbors) = outgoing.get(&agent) else {
            continue;
        };
        for &next in neighbors {
            if next == source {
                return true;
            }
            if visited.insert(next) {
                stack.push(next);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EdgeId, EdgeMode, WorkspaceId};
    use uuid::Uuid;

    const A: AgentId = AgentId(Uuid::from_u128(1));
    const B: AgentId = AgentId(Uuid::from_u128(2));
    const C: AgentId = AgentId(Uuid::from_u128(3));
    const D: AgentId = AgentId(Uuid::from_u128(4));

    fn edge(source: AgentId, target: AgentId) -> AgentEdge {
        AgentEdge {
            handoff_format: Default::default(),
            id: EdgeId(Uuid::from_u128(
                source.0.as_u128() << 64 | target.0.as_u128(),
            )),
            workspace_id: Some(WorkspaceId(Uuid::nil())),
            source_agent_id: source,
            target_agent_id: target,
            mode: EdgeMode::Manual,
            transform_template: None,
            created_at: 0,
        }
    }

    #[test]
    fn self_loop() {
        assert!(would_create_cycle(&[], A, A));
    }

    #[test]
    fn direct_cycle() {
        assert!(would_create_cycle(&[edge(A, B)], B, A));
    }

    #[test]
    fn transitive_cycle() {
        let edges = [edge(A, B), edge(B, C), edge(A, D)];
        assert!(would_create_cycle(&edges, C, A));
    }

    #[test]
    fn valid_dag() {
        let edges = [edge(A, B), edge(A, C), edge(B, D)];
        assert!(!would_create_cycle(&edges, C, D));
        assert!(!would_create_cycle(&edges, A, D));
    }

    #[test]
    fn unrelated_existing_cycle_terminates() {
        assert!(!would_create_cycle(&[edge(A, B), edge(B, A)], C, A));
    }
}
