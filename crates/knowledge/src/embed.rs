use async_trait::async_trait;
use core_domain::*;
use std::sync::Arc;
use storage::SecretStore;
use tokio_util::sync::CancellationToken;

#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn model_key(&self) -> String;
    async fn embed_batch(
        &self,
        texts: &[String],
        cancel: CancellationToken,
    ) -> AppResult<Vec<Vec<f32>>>;
}
fn invalid() -> AppError {
    AppError::Provider("Invalid embedding response".into())
}
pub fn normalize(mut v: Vec<f32>) -> AppResult<Vec<f32>> {
    let n = v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    if !n.is_finite() || n == 0. || v.len() > 16384 {
        return Err(invalid());
    }
    for value in &mut v {
        *value = (f64::from(*value) / n) as f32
    }
    Ok(v)
}

pub struct LocalHashEmbedder;
impl LocalHashEmbedder {
    fn embed(text: &str) -> AppResult<Vec<f32>> {
        let mut v = vec![0.; 256];
        // Fixed FNV-1a seed, signed feature hashing. Word and trigram namespaces differ.
        let mut feature = |seed: u32, chars: &[char], weight: f32| {
            let hash = chars.iter().fold(2166136261 ^ seed, |h, c| {
                (h ^ (*c as u32)).wrapping_mul(16777619)
            });
            let i = ((hash ^ (hash >> 16)) & 255) as usize;
            v[i] += if hash >> 31 == 0 { weight } else { -weight };
        };
        let lower = text.to_lowercase();
        for word in lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
        {
            let chars: Vec<_> = word.chars().collect();
            feature(1, &chars, 2.);
            for tri in chars.windows(3) {
                feature(2, tri, 1.)
            }
        }
        if v.iter().all(|x| *x == 0.) && !lower.trim().is_empty() {
            feature_fallback(&mut v, &lower)
        }
        normalize(v)
    }
}
fn feature_fallback(v: &mut [f32], text: &str) {
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        v[c as usize % 256] += 1.
    }
}

#[async_trait]
impl EmbeddingProvider for LocalHashEmbedder {
    fn model_key(&self) -> String {
        "local-fnv-trigram-v1".into()
    }
    async fn embed_batch(
        &self,
        texts: &[String],
        cancel: CancellationToken,
    ) -> AppResult<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for t in texts {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            vectors.push(Self::embed(t)?);
            tokio::task::yield_now().await;
        }
        Ok(vectors)
    }
}

pub struct ApiEmbeddingProvider {
    config: ApiServiceConfig,
    model: ModelId,
    session: api_services::EmbeddingSession,
}
impl ApiEmbeddingProvider {
    pub fn check_text(&self, value: &str) -> AppResult<()> {
        self.session.check_text(value)
    }
    pub async fn new(
        config: ApiServiceConfig,
        model: ModelId,
        secrets: Arc<dyn SecretStore>,
    ) -> AppResult<Self> {
        config.validate()?;
        validate_embedding_model(&model.0)?;
        if config.vendor == ApiVendor::Anthropic {
            return Err(AppError::Validation(
                "Select an OpenAI or Gemini profile".into(),
            ));
        }
        let session = api_services::EmbeddingSession::open(&config, secrets).await?;
        session.check_text(&model.0)?;
        Ok(Self {
            config,
            model,
            session,
        })
    }
    async fn request(&self, texts: &[String]) -> AppResult<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(16) {
            let reply = self.session.batch(&self.model.0, batch).await?;
            let openai = self.config.vendor == ApiVendor::OpenAi;
            let items = reply[if openai { "data" } else { "embeddings" }]
                .as_array()
                .filter(|a| a.len() == batch.len())
                .ok_or_else(invalid)?;
            let mut ordered = vec![None; batch.len()];
            for (i, item) in items.iter().enumerate() {
                let index = if openai && !item["index"].is_null() {
                    usize::try_from(item["index"].as_u64().ok_or_else(invalid)?)
                        .map_err(|_| invalid())?
                } else {
                    i
                };
                let dest = ordered
                    .get_mut(index)
                    .filter(|v| v.is_none())
                    .ok_or_else(invalid)?;
                let floats = item[if openai { "embedding" } else { "values" }]
                    .as_array()
                    .ok_or_else(invalid)?;
                *dest = Some(normalize(
                    floats
                        .iter()
                        .map(|x| x.as_f64().map(|x| x as f32).ok_or_else(invalid))
                        .collect::<AppResult<_>>()?,
                )?);
            }
            vectors.extend(ordered.into_iter().flatten());
        }
        if vectors.iter().any(|v| v.len() != vectors[0].len()) {
            return Err(invalid());
        }
        Ok(vectors)
    }
}
#[async_trait]
impl EmbeddingProvider for ApiEmbeddingProvider {
    fn model_key(&self) -> String {
        format!("{}:{}:{}", self.config.vendor, self.config.id, self.model)
    }
    async fn embed_batch(
        &self,
        texts: &[String],
        cancel: CancellationToken,
    ) -> AppResult<Vec<Vec<f32>>> {
        tokio::select! {biased;_=cancel.cancelled()=>Err(AppError::Cancelled),res=self.request(texts)=>res}
    }
}
