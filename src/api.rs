use serde::Deserialize;

#[derive(Debug, Deserialize, Clone)]
pub struct Comment {
    pub id: i32,
    #[serde(default)]
    pub kids: Vec<i32>,
    pub by: Option<String>,
    pub text: Option<String>,
    pub time: Option<i32>,
    pub deleted: Option<bool>,
    pub dead: Option<bool>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Story {
    pub id: i32,
    pub text: Option<String>,
    pub by: Option<String>,
    pub descendants: Option<i32>,
    pub kids: Option<Vec<i32>>,
    pub score: Option<i32>,
    pub time: Option<i32>,
    pub title: String,
    pub url: Option<String>,
}

impl Story {
    pub fn thread_url(&self) -> String {
        format!("https://news.ycombinator.com/item?id={}", self.id)
    }

    pub fn domain(&self) -> &str {
        let Some(url) = self.url.as_deref() else {
            return "news.ycombinator.com";
        };
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .unwrap_or(url);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        host.strip_prefix("www.").unwrap_or(host)
    }
}

use std::time::{SystemTime, UNIX_EPOCH};
pub fn time_ago(unix_timestamp: i32) -> String {
    let age = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(unix_timestamp.max(0) as u64);
    match age {
        0..60 => "now".into(),
        60..3600 => format!("{}m", age / 60),
        3600..86400 => format!("{}h", age / 3600),
        _ => format!("{}d", age / 86400),
    }
}

#[derive(Clone)]
pub struct HnClient {
    client: reqwest::Client,
}

impl HnClient {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
        }
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> reqwest::Result<T> {
        self.client
            .get(format!("https://hacker-news.firebaseio.com/v0/{path}.json"))
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    pub async fn stories(&self, feed: &str) -> reqwest::Result<Batch<Story>> {
        let route = match feed {
            "Jobs" => "jobstories".to_owned(),
            name => format!("{}stories", name.to_lowercase()),
        };
        let ids: Vec<i32> = self.get(&route).await?;
        Ok(self.items(&ids[..ids.len().min(30)]).await)
    }

    pub async fn story(&self, id: i32) -> reqwest::Result<Story> {
        self.get(&format!("item/{id}")).await
    }

    pub async fn items<T: serde::de::DeserializeOwned>(&self, ids: &[i32]) -> Batch<T> {
        use futures::{StreamExt, stream};
        let mut requests = stream::iter(
            ids.iter()
                .copied()
                .map(|id| async move { (id, self.get::<Option<T>>(&format!("item/{id}")).await) }),
        )
        .buffered(12);

        let mut items = Vec::new();
        let mut failed = Vec::new();
        let mut unavailable = Vec::new();
        while let Some((id, result)) = requests.next().await {
            match result {
                Ok(Some(item)) => items.push(item),
                Ok(None) => unavailable.push(id),
                Err(_) => failed.push(id),
            }
        }
        Batch {
            items,
            failed,
            unavailable,
        }
    }
}

pub struct Batch<T> {
    pub items: Vec<T>,
    pub failed: Vec<i32>,
    pub unavailable: Vec<i32>,
}

pub fn strip_html(s: &str) -> String {
    // Turn breaks into newlines before tags are stripped, or <p> never survives.
    let normalized = s
        .replace("<p>", "\n\n")
        .replace("</p>", "\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");

    let mut out = String::new();
    let mut in_tag = false;

    for ch in normalized.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }

    out.replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&#x2F;", "/")
}
