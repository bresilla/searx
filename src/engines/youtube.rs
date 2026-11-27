//! YouTube engine, read from the results page's `ytInitialData` (no API key),
//! like upstream's `searx/engines/youtube_noapi.py`.

use std::sync::Arc;

use crate::engine::util::*;
use crate::engine::{
    Engine, EngineDefaults, EngineError, EngineItem, EngineMeta, EngineRequest, EngineResponse,
};
use crate::query::{Query, TimeRange};
use crate::results::Template;
use crate::settings::EngineConfig;

const DEFAULTS: EngineDefaults = EngineDefaults {
    categories: &["videos"],
    shortcut: "yt",
    paging: false,
    time_range_support: true,
    safesearch: false,
    language_support: false,
    weight: 1.0,
    timeout: 5.0,
};

const SEARCH_URL: &str = "https://www.youtube.com/results";
const MARKER: &str = "var ytInitialData = ";

/// YouTube's own `sp` filter for an upload date range.
fn upload_filter(range: TimeRange) -> &'static str {
    match range {
        TimeRange::Day => "EgIIAg%3D%3D",
        TimeRange::Week => "EgIIAw%3D%3D",
        TimeRange::Month => "EgIIBA%3D%3D",
        TimeRange::Year => "EgIIBQ%3D%3D",
    }
}

/// YouTube's search results page.
pub struct YouTube {
    meta: EngineMeta,
}

impl YouTube {
    pub fn from_config(config: &EngineConfig) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            meta: EngineMeta::from_config(config, DEFAULTS),
        }))
    }
}

impl Engine for YouTube {
    fn meta(&self) -> &EngineMeta {
        &self.meta
    }

    fn build_request(&self, query: &Query, _pageno: u32) -> Result<EngineRequest, EngineError> {
        let mut url = format!(
            "{SEARCH_URL}?{}",
            query_string(&[
                ("search_query", query.query_text()),
                ("hl", "en".to_string()),
                ("gl", "US".to_string()),
            ])
        );
        if let Some(range) = query.time_range {
            url.push_str("&sp=");
            url.push_str(upload_filter(range));
        }
        Ok(EngineRequest::get(url)
            // Without these YouTube answers EU visitors with its consent page.
            .cookie("CONSENT", "YES+")
            .cookie("SOCS", "CAI")
            .header("Accept-Language", "en-US,en;q=0.9"))
    }

    fn parse(
        &self,
        response: &EngineResponse,
        _query: &Query,
    ) -> Result<Vec<EngineItem>, EngineError> {
        let page = response.text();
        let Some(data) = initial_data(&page) else {
            return Err(EngineError::Message("no ytInitialData on the page".into()));
        };
        let mut videos = Vec::new();
        collect_videos(&data, &mut videos);
        Ok(videos.into_iter().filter_map(video).collect())
    }
}

/// The JSON object assigned to `ytInitialData` in the page's script.
fn initial_data(page: &str) -> Option<serde_json::Value> {
    let start = page.find(MARKER)? + MARKER.len();
    let rest = &page[start..];
    let end = rest.find(";</script>")?;
    serde_json::from_str(&rest[..end]).ok()
}

/// Every `videoRenderer` anywhere in the tree, in page order (shelves included).
fn collect_videos<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key == "videoRenderer" {
                    out.push(child);
                } else {
                    collect_videos(child, out);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_videos(item, out)),
        _ => {}
    }
}

/// The text of a `{simpleText}` or `{runs: [{text}]}` field.
fn text_of(value: &serde_json::Value, key: &str) -> String {
    let Some(field) = value.get(key) else {
        return String::new();
    };
    if let Some(text) = field.get("simpleText").and_then(serde_json::Value::as_str) {
        return text.to_string();
    }
    field
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .map(|runs| runs.iter().filter_map(|run| run.get("text")?.as_str()).collect())
        .unwrap_or_default()
}

fn video(item: &serde_json::Value) -> Option<EngineItem> {
    let id = json_str(item, "videoId");
    let title = text_of(item, "title");
    if id.is_empty() || title.is_empty() {
        return None;
    }
    let content = item
        .get("detailedMetadataSnippets")
        .and_then(|snippets| snippets.get(0))
        .map(|snippet| text_of(snippet, "snippetText"))
        .unwrap_or_else(|| text_of(item, "descriptionSnippet"));
    Some(
        ResultBuilder::new(format!("https://www.youtube.com/watch?v={id}"), title)
            .template(Template::Videos)
            .content(content)
            .author(text_of(item, "ownerText"))
            .thumbnail(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"))
            .metadata("length", text_of(item, "lengthText"))
            .metadata("views", text_of(item, "viewCountText"))
            .metadata("published", text_of(item, "publishedTimeText"))
            .metadata("iframe_src", format!("https://www.youtube-nocookie.com/embed/{id}"))
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"<html><script>var ytInitialData = {"contents":{"twoColumnSearchResultsRenderer":{"primaryContents":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[
      {"videoRenderer":{"videoId":"JCeYq72Sko0","title":{"runs":[{"text":"Ultimate Nix Flakes Guide"}]},
        "ownerText":{"runs":[{"text":"Vimjoyer"}]},"lengthText":{"simpleText":"17:08"},
        "viewCountText":{"simpleText":"122,950 views"},"publishedTimeText":{"simpleText":"2y ago"},
        "descriptionSnippet":{"runs":[{"text":"Flakes, "},{"text":"explained"}]}}},
      {"gridShelfViewModel":{"contents":[{"videoRenderer":{"videoId":"abc123","title":{"runs":[{"text":"In a shelf"}]}}}]}},
      {"videoRenderer":{"videoId":"","title":{"runs":[{"text":"no id"}]}}}
    ]}}]}}}}};</script></html>"#;

    fn engine() -> Arc<YouTube> {
        YouTube::from_config(&EngineConfig::new("youtube", "youtube", "yt", &["videos"])).unwrap()
    }

    #[test]
    fn parses_videos_from_initial_data() {
        let response = EngineResponse::new(200, SEARCH_URL, FIXTURE.as_bytes().to_vec());
        let query = Query::parse("nix flakes", &crate::engine::EngineRegistry::default(), &[]);
        let items = engine().parse(&response, &query).unwrap();
        assert_eq!(items.len(), 2);
        let EngineItem::Result(first) = &items[0] else { panic!("not a result") };
        assert_eq!(first.url, "https://www.youtube.com/watch?v=JCeYq72Sko0");
        assert_eq!(first.title, "Ultimate Nix Flakes Guide");
        assert_eq!(first.content, "Flakes, explained");
        assert_eq!(first.author.as_deref(), Some("Vimjoyer"));
        assert_eq!(first.metadata.get("length").map(String::as_str), Some("17:08"));
    }

    #[test]
    fn missing_data_is_an_error() {
        let response = EngineResponse::new(200, SEARCH_URL, b"<html></html>".to_vec());
        let query = Query::parse("x", &crate::engine::EngineRegistry::default(), &[]);
        assert!(engine().parse(&response, &query).is_err());
    }

    #[test]
    fn time_range_adds_the_upload_filter() {
        let mut query = Query::parse("x", &crate::engine::EngineRegistry::default(), &[]);
        query.time_range = Some(TimeRange::Week);
        let request = engine().build_request(&query, 1).unwrap();
        assert!(request.url.starts_with("https://www.youtube.com/results?search_query=x"));
        assert!(request.url.ends_with("&sp=EgIIAw%3D%3D"));
        assert!(request.cookies.iter().any(|(name, _)| name == "SOCS"));
    }
}
