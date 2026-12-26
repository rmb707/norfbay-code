use crate::obsidian::ObsidianBridge;
use nb_core::Store;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallHit {
    pub source: String, // "obsidian" | "timeline_fts" | "local_llm_recall"
    pub path_or_id: String,
    pub snippet: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallResponse {
    pub query: String,
    pub reranked: bool,
    pub backend: String,
    pub hits: Vec<RecallHit>,
}

/// Hybrid recall across Obsidian Agent Memory + NB Code FTS5 timeline,
/// reranked by the model at `NB_RERANK_URL` when that is set.
pub async fn hybrid_recall(
    store: &Store,
    project_id: &str,
    obsidian: Option<&ObsidianBridge>,
    query: &str,
    limit: usize,
) -> RecallResponse {
    let mut candidates: Vec<RecallHit> = Vec::new();

    // 1. Local SQLite FTS5 across this project's unbroken Master history (instant)
    if let Ok(fts_hits) = store.recall_messages(project_id, query, limit) {
        for (item_id, role, snippet) in fts_hits {
            candidates.push(RecallHit { source: format!("timeline:{role}"), path_or_id: item_id, snippet, score: 0.65 });
        }
    }

    // 2. Direct Obsidian Agent Memory vault keyword scan (instant)
    if let Some(obs) = obsidian {
        for (path, snippet) in obs.search_vault_keyword(query, limit * 2) {
            candidates.push(RecallHit { source: "obsidian".into(), path_or_id: path.display().to_string(), snippet, score: 0.6 });
        }
    }

    // 3. Rerank by meaning. The snippets leave this computer, so only to an address the user set.
    let mut reranked = false;
    let mut backend = "sqlite-fts5+obsidian-keyword".to_string();

    if !candidates.is_empty()
        && let Ok(rerank_url) = std::env::var("NB_RERANK_URL")
    {
        let docs: Vec<String> = candidates.iter().map(|c| c.snippet.clone()).collect();
        if let Ok(scores) = call_reranker(&rerank_url, query, &docs).await {
            for (idx, score) in scores {
                if let Some(hit) = candidates.get_mut(idx) {
                    hit.score = score;
                }
            }
            candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
            reranked = true;
            backend = "reranker+fts5+obsidian".to_string();
        }
    }

    candidates.truncate(limit);
    RecallResponse { query: query.to_string(), reranked, backend, hits: candidates }
}

async fn call_reranker(url: &str, query: &str, documents: &[String]) -> anyhow::Result<Vec<(usize, f64)>> {
    let client = Client::builder().timeout(Duration::from_secs(4)).build()?;
    let body = serde_json::json!({
        "model": "local-rerank",
        "query": query,
        "documents": documents,
        "top_n": documents.len().min(20),
    });
    let resp = client.post(url).json(&body).send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("reranker returned HTTP {}", resp.status());
    }
    let json: serde_json::Value = resp.json().await?;
    let mut out = Vec::new();
    if let Some(results) = json.get("results").and_then(|v| v.as_array()) {
        for r in results {
            if let (Some(idx), Some(score)) =
                (r.get("index").and_then(|v| v.as_u64()), r.get("relevance_score").or_else(|| r.get("score")).and_then(|v| v.as_f64()))
            {
                out.push((idx as usize, score));
            }
        }
    }
    Ok(out)
}
