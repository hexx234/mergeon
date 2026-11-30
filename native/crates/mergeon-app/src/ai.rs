//! Proveedor de IA: normalización de la URL base, endpoints y listado de
//! modelos (`GET {base}/models`).
//!
//! La URL se guarda tal como la escribe el usuario (`settings.ai.baseUrl`) y se
//! completa con lo que falte (`/v1`, `/models`…) en el momento de la petición:
//! así pegar `https://api.openai.com`, `https://api.openai.com/v1` o
//! `https://api.openai.com/v1/chat/completions` funciona igual.

use std::time::Duration;

use mergeon_store::{AiApiType, AiSettings};
use serde_json::Value;

/// Tiempo máximo de una petición al proveedor.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Endpoint que el usuario puede pegar completo y que no forma parte de la base.
const ENDPOINT_SUFFIXES: [&str; 5] = [
    "/chat/completions",
    "/completions",
    "/responses",
    "/models",
    "/embeddings",
];

/// Un segmento que ya es una versión de API (`v1`, `v1beta`, `v4`…): en ese caso
/// no se añade `/v1`.
fn is_version_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    rest.chars()
        .next()
        .is_some_and(|first| first.is_ascii_digit())
}

/// Normaliza la URL base del proveedor: sin espacios, sin barra final, sin el
/// endpoint pegado y con `/v1` cuando no hay ya un segmento de versión.
pub fn normalize_base_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // La query y el fragmento no forman parte de la base.
    let bare = raw.split(['?', '#']).next().unwrap_or(raw);
    let mut base = bare.trim_end_matches('/').to_string();
    for suffix in ENDPOINT_SUFFIXES {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.trim_end_matches('/').to_string();
            break;
        }
    }
    if base.is_empty() {
        return None;
    }
    if is_version_segment(base.rsplit('/').next().unwrap_or_default()) {
        Some(base)
    } else {
        Some(format!("{base}/v1"))
    }
}

/// `GET {base}/models`: lista los modelos del proveedor.
pub fn models_url(base: &str) -> String {
    format!("{base}/models")
}

/// Endpoint de completado según el tipo de API elegido.
pub fn completion_url(base: &str, api_type: AiApiType) -> String {
    match api_type {
        AiApiType::Chat => format!("{base}/chat/completions"),
        AiApiType::Responses => format!("{base}/responses"),
    }
}

fn push_model(models: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if !id.is_empty() && !models.iter().any(|model| model == id) {
        models.push(id.to_string());
    }
}

/// Los identificadores de modelo de la respuesta de `GET /models`.
///
/// Se aceptan las formas habituales: `{ "data": [{ "id": … }] }` (OpenAI y
/// compatibles), `{ "models": [{ "name" | "model" | "id": … }] }` (Ollama y
/// proxies) y una lista suelta de textos.
pub fn parse_models(body: &str) -> Result<Vec<String>, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|error| format!("Invalid JSON: {error}"))?;
    let mut models = Vec::new();

    if let Some(items) = value.get("data").and_then(Value::as_array) {
        for item in items {
            match item {
                Value::String(id) => push_model(&mut models, id),
                _ => {
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        push_model(&mut models, id);
                    }
                }
            }
        }
    }
    if models.is_empty()
        && let Some(items) = value.get("models").and_then(Value::as_array)
    {
        for item in items {
            match item {
                Value::String(id) => push_model(&mut models, id),
                _ => {
                    for key in ["name", "model", "id"] {
                        if let Some(id) = item.get(key).and_then(Value::as_str) {
                            push_model(&mut models, id);
                        }
                    }
                }
            }
        }
    }
    if models.is_empty()
        && let Some(items) = value.as_array()
    {
        for item in items {
            if let Some(id) = item.as_str() {
                push_model(&mut models, id);
            }
        }
    }

    if models.is_empty() {
        return Err("The provider did not return any model".to_string());
    }
    models.sort();
    Ok(models)
}

/// Cuerpo de error recortado para enseñarlo en Settings.
fn error_snippet(body: &str) -> String {
    let body = body.trim();
    let snippet: String = body.chars().take(200).collect();
    if snippet.is_empty() {
        String::new()
    } else {
        format!(": {snippet}")
    }
}

/// Lista los modelos del proveedor configurado (`settings.ai`).
///
/// Es síncrono: quien lo llama lo ejecuta en el pool de bloqueo (`AppModel`).
pub fn fetch_models(settings: &AiSettings) -> Result<Vec<String>, String> {
    let base =
        normalize_base_url(&settings.base_url).ok_or_else(|| "Enter the model URL".to_string())?;
    let api_key = settings.api_key.trim();
    if api_key.is_empty() {
        return Err("Enter the API key".to_string());
    }

    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .user_agent(concat!("Mergeon/", env!("CARGO_PKG_VERSION")))
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let mut response = agent
        .get(models_url(&base))
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Accept", "application/json")
        .call()
        .map_err(|error| format!("Network error: {error}"))?;

    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("Network error: {error}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}{}", error_snippet(&body)));
    }
    parse_models(&body)
}

/// Instrucciones de la app cuando el usuario no escribió un prompt propio.
pub const DEFAULT_COMMIT_PROMPT: &str = "You write git commit messages for the staged changes below. Answer in plain text, without labels, code fences or translation: the first line is the summary (imperative mood, at most 72 characters, no trailing period), then an empty line, then the description as short bullet points explaining what changed and why.";

/// Tope del diff que se manda al modelo (caracteres).
const MAX_DIFF_CHARS: usize = 24_000;

/// Cuerpo de la petición de completado, según el tipo de API.
fn completion_body(settings: &AiSettings, instructions: &str, input: &str) -> Value {
    match settings.api_type {
        AiApiType::Chat => serde_json::json!({
            "model": settings.model,
            "temperature": 0.2,
            "stream": false,
            "messages": [
                { "role": "system", "content": instructions },
                { "role": "user", "content": input },
            ],
        }),
        AiApiType::Responses => serde_json::json!({
            "model": settings.model,
            "instructions": instructions,
            "input": input,
        }),
    }
}

/// El texto que devolvió el modelo, según el tipo de API.
fn completion_text(api_type: AiApiType, value: &Value) -> Option<String> {
    match api_type {
        AiApiType::Chat => value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|message| message.get("content"))
            .and_then(Value::as_str)
            .map(str::to_string),
        AiApiType::Responses => {
            if let Some(text) = value.get("output_text").and_then(Value::as_str) {
                return Some(text.to_string());
            }
            let mut text = String::new();
            for item in value.get("output").and_then(Value::as_array)? {
                for content in item
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(piece) = content.get("text").and_then(Value::as_str) {
                        text.push_str(piece);
                    }
                }
            }
            (!text.is_empty()).then_some(text)
        }
    }
}

/// Pide al modelo que complete `input` con `instructions`.
fn complete(settings: &AiSettings, instructions: &str, input: &str) -> Result<String, String> {
    let base =
        normalize_base_url(&settings.base_url).ok_or_else(|| "Enter the model URL".to_string())?;
    let api_key = settings.api_key.trim();
    if api_key.is_empty() {
        return Err("Enter the API key".to_string());
    }
    if settings.model.trim().is_empty() {
        return Err("Pick a model first".to_string());
    }

    let body = completion_body(settings, instructions, input);
    let payload =
        serde_json::to_string(&body).map_err(|error| format!("Invalid request: {error}"))?;
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(REQUEST_TIMEOUT * 4))
        .user_agent(concat!("Mergeon/", env!("CARGO_PKG_VERSION")))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent
        .post(completion_url(&base, settings.api_type))
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send(payload.as_str())
        .map_err(|error| format!("Network error: {error}"))?;

    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("Network error: {error}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}{}", error_snippet(&text)));
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|error| format!("Invalid JSON: {error}"))?;
    completion_text(settings.api_type, &value)
        .ok_or_else(|| "The model returned an empty answer".to_string())
}

/// Separa la respuesta en asunto (primera línea) y cuerpo, quitando las vallas
/// de código y las etiquetas que algunos modelos añaden.
pub fn split_commit_draft(text: &str) -> (String, String) {
    let mut summary = String::new();
    let mut body = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            continue;
        }
        let cleaned = trimmed
            .strip_prefix("Summary:")
            .or_else(|| trimmed.strip_prefix("summary:"))
            .or_else(|| trimmed.strip_prefix("Subject:"))
            .map(str::trim)
            .unwrap_or(trimmed);
        if summary.is_empty() {
            if cleaned.is_empty() {
                continue;
            }
            summary = cleaned.to_string();
            continue;
        }
        let cleaned_body = cleaned
            .strip_prefix("Description:")
            .or_else(|| cleaned.strip_prefix("description:"))
            .map(str::trim)
            .unwrap_or(cleaned);
        body.push(cleaned_body.to_string());
    }
    (summary, body.join("\n").trim().to_string())
}

/// Pide al modelo un asunto y una descripción para el `diff` preparado.
pub fn draft_commit_message(settings: &AiSettings, diff: &str) -> Result<(String, String), String> {
    let instructions = if settings.prompt.trim().is_empty() {
        DEFAULT_COMMIT_PROMPT
    } else {
        settings.prompt.trim()
    };
    let diff = if diff.chars().count() > MAX_DIFF_CHARS {
        let cut: String = diff.chars().take(MAX_DIFF_CHARS).collect();
        format!("{cut}\n… (diff truncated)")
    } else {
        diff.to_string()
    };
    let answer = complete(settings, instructions, &diff)?;
    let (summary, body) = split_commit_draft(&answer);
    if summary.is_empty() {
        return Err("The model did not return a summary".to_string());
    }
    Ok((summary, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_completa_lo_que_falta() {
        assert_eq!(
            normalize_base_url("https://api.openai.com").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            normalize_base_url("  https://api.openai.com/  ").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            normalize_base_url("https://api.openai.com/v1").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            normalize_base_url("http://localhost:11434").as_deref(),
            Some("http://localhost:11434/v1")
        );
    }

    #[test]
    fn base_url_respeta_versiones_y_recorta_endpoints() {
        assert_eq!(
            normalize_base_url("https://open.bigmodel.cn/api/paas/v4").as_deref(),
            Some("https://open.bigmodel.cn/api/paas/v4")
        );
        assert_eq!(
            normalize_base_url("https://api.openai.com/v1/chat/completions").as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            normalize_base_url("https://ark.cn-beijing.volces.com/api/v3/models").as_deref(),
            Some("https://ark.cn-beijing.volces.com/api/v3")
        );
        assert_eq!(
            normalize_base_url("https://proxy.example.com/v1/responses?trace=1").as_deref(),
            Some("https://proxy.example.com/v1")
        );
    }

    #[test]
    fn base_url_vacia_no_es_nada() {
        assert_eq!(normalize_base_url(""), None);
        assert_eq!(normalize_base_url("   "), None);
    }

    #[test]
    fn endpoints_por_tipo_de_api() {
        assert_eq!(
            completion_url("https://api.openai.com/v1", AiApiType::Chat),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            completion_url("https://api.openai.com/v1", AiApiType::Responses),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            models_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
    }

    #[test]
    fn lee_los_modelos_de_openai_y_compatibles() {
        let body =
            r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"gpt-4o-mini"},{"id":"gpt-4o"}]}"#;
        assert_eq!(
            parse_models(body).unwrap(),
            vec!["gpt-4o".to_string(), "gpt-4o-mini".to_string()]
        );
    }

    #[test]
    fn lee_los_modelos_de_ollama_y_listas_sueltas() {
        let body =
            r#"{"models":[{"name":"llama3.2:3b","model":"llama3.2:3b"},{"name":"qwen2.5:7b"}]}"#;
        assert_eq!(
            parse_models(body).unwrap(),
            vec!["llama3.2:3b".to_string(), "qwen2.5:7b".to_string()]
        );
        assert_eq!(
            parse_models(r#"["b","a"]"#).unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn separa_asunto_y_cuerpo() {
        let (summary, body) = split_commit_draft(
            "Add the AI fill button\n\n- Calls the configured model\n- Fills summary and description",
        );
        assert_eq!(summary, "Add the AI fill button");
        assert_eq!(
            body,
            "- Calls the configured model\n- Fills summary and description"
        );

        let (summary, body) = split_commit_draft(
            "```\nSummary: Fix the terminal resize\n\nDescription:\nIt kept the old size.\n```",
        );
        assert_eq!(summary, "Fix the terminal resize");
        assert_eq!(body, "It kept the old size.");

        assert_eq!(split_commit_draft(""), (String::new(), String::new()));
    }

    #[test]
    fn sin_modelos_es_un_error() {
        assert!(parse_models(r#"{"data":[]}"#).is_err());
        assert!(parse_models("not json").is_err());
    }

    /// Un servidor local de una sola petición: comprueba la URL, la cabecera
    /// `Authorization` y el parseo de la respuesta.
    #[test]
    fn pide_los_modelos_con_la_clave() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            let body = r#"{"data":[{"id":"modelo-b"},{"id":"modelo-a"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            request
        });

        let settings = AiSettings {
            base_url: format!("http://127.0.0.1:{port}"),
            api_key: "sk-prueba".to_string(),
            ..Default::default()
        };
        let models = fetch_models(&settings).unwrap();
        assert_eq!(models, vec!["modelo-a".to_string(), "modelo-b".to_string()]);

        let request = server.join().unwrap();
        assert!(
            request.starts_with("GET /v1/models "),
            "petición: {request}"
        );
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer sk-prueba"),
            "petición: {request}"
        );
    }
}
