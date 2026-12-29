//! Browser simulation. URLs identify fixtures, never request destinations.
mod key;
mod managed;
mod outline;

#[cfg(test)]
mod tests;

pub(super) use managed::{Managed, notebook};

use super::Integrations;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use key::Key;
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const MAX_TEXT: usize = 50_000;
const MAX_PAGES: usize = 16;
const MAX_UPLOAD: usize = 25_000_000;
const MAX_DOWNLOAD: usize = 50_000_000;
const MAX_IMAGE: usize = 5_000_000;

#[derive(Default)]
pub(super) struct Browser(Mutex<Session>);

// Last tab is focused, last history entry is displayed. Both lists are
// bounded together. Never recycle ref generations or tab IDs on close.
#[derive(Default)]
struct Session {
    tabs: Vec<Tab>,
    next_tab: u64,
    generation: u64,
    refs: Vec<usize>,
    download: Option<Download>,
    pending: bool,
}

struct Tab {
    id: u64,
    history: Vec<Page>,
}

struct Page {
    url: Url,
    fixture: Fixture,
    focus: Option<usize>,
    selected: bool,
    scroll: f64,
}

#[derive(Deserialize)]
struct Fixture {
    #[serde(default)]
    title: String,
    elements: Vec<Node>,
    #[serde(default)]
    downloads: Vec<Download>,
    image: Option<String>,
}

#[derive(Deserialize)]
struct Download {
    name: String,
    data: String,
    #[serde(default)]
    pending: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Node {
    role: String,
    label: String,
    #[serde(rename = "type")]
    kind: String,
    value: Option<String>,
    level: Option<usize>,
    disabled: bool,
    #[serde(alias = "readOnly")]
    readonly: bool,
    hidden: bool,
    required: bool,
    checked: bool,
    placeholder: String,
    options: Vec<String>,
    href: Option<String>,
    target: String,
    rect: Option<[f64; 4]>,
}

impl Node {
    fn protected(&self) -> bool {
        self.kind.trim().eq_ignore_ascii_case("password")
            || self.role.eq_ignore_ascii_case("password")
    }

    fn actionable(&self) -> bool {
        !self.hidden && !matches!(self.role.as_str(), "" | "heading" | "text" | "frame")
    }

    fn editable(&self) -> bool {
        self.role == "textbox"
            && !self.disabled
            && !self.readonly
            && !self.protected()
            && !matches!(
                self.kind.trim().to_ascii_lowercase().as_str(),
                "file"
                    | "checkbox"
                    | "radio"
                    | "button"
                    | "submit"
                    | "reset"
                    | "hidden"
                    | "image"
                    | "range"
                    | "color"
            )
    }

    fn hit(&self, x: f64, y: f64) -> bool {
        self.actionable()
            && self.rect.is_some_and(|[left, top, width, height]| {
                (left..left + width).contains(&x) && (top..top + height).contains(&y)
            })
    }

    fn centre(&self) -> Option<(f64, f64)> {
        let [x, y, width, height] = self.rect?;
        (width >= 1.0 && height >= 1.0).then_some((x + width / 2.0, y + height / 2.0))
    }
}

fn site(mut url: Url) -> Result<Url> {
    ensure!(
        url.host_str()
            .is_some_and(|host| host.ends_with(".invalid"))
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(url.scheme(), "http" | "https")
            && url.port().is_none(),
        "bad fixture site"
    );
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

impl Browser {
    pub(super) async fn command(
        &self,
        services: &Integrations,
        bot: &str,
        input: &Value,
    ) -> Result<Value> {
        // Serialize the grant with the action. A slower open must not replace
        // the page underneath a later read or click.
        let mut session = self.0.lock().await;
        let verb = input["verb"].as_str().context("missing verb")?;
        if verb == "close" {
            session.tabs.clear();
            session.refs.clear();
            session.download = None;
            session.pending = false;
            return Ok(json!({"ok":true}));
        }
        let mut access = services.browser_access(bot)?;
        let (url, new_tab) = if verb == "open" {
            let raw = input["url"].as_str().unwrap_or_default().trim();
            if raw.is_empty() {
                session.page()?;
                return Ok(json!({"opened":true,"ok":true}));
            }
            let url = site(Url::parse(raw)?)?;
            if input["keep"] == true
                && session
                    .tabs
                    .last()
                    .is_some_and(|tab| tab.current().url.origin() == url.origin())
            {
                return Ok(json!({"opened":true,"ok":true}));
            }
            (url, input["new_tab"] == true)
        } else {
            let mut navigation = None;
            let answer = session.apply(verb, input, &mut navigation)?;
            let Some(destination) = navigation else {
                return Ok(answer);
            };
            destination
        };
        ensure!(
            session.tabs.iter().map(|t| t.history.len()).sum::<usize>() < MAX_PAGES,
            "fixture page capacity"
        );
        let mut grant = access
            .during(services.0.hub.post(
                "runners/me/browser-exit/tunnels",
                &json!({"host":url.host_str(),"port":url.port_or_known_default(),"bot":bot}),
                "",
            ))
            .await?;
        let mut fixture: Fixture = serde_json::from_value(grant["page"].take())?;
        ensure!(fixture.elements.len() <= 500, "invalid page");
        for node in &mut fixture.elements {
            if node.protected() {
                node.value = None;
                node.options.clear();
                node.placeholder.clear();
            }
        }
        let _state = services.0.state.lock().unwrap();
        access.check()?;
        let page = Page {
            url,
            fixture,
            focus: None,
            selected: false,
            scroll: 0.0,
        };
        let tab = session.navigate(page, new_tab);
        Ok(json!({"opened":true,"ok":true,"tab":tab}))
    }
}

impl Tab {
    fn current(&self) -> &Page {
        self.history.last().expect("nonempty tab")
    }
}

impl Session {
    fn navigate(&mut self, mut page: Page, new_tab: bool) -> u64 {
        self.refs.clear();
        // The fixture lists arrivals in order. A pending transfer never
        // displaces the latest complete file, even across page changes.
        for file in page.fixture.downloads.drain(..) {
            let leaf = file.name.rsplit(['/', '\\']).next().unwrap_or_default();
            if file.pending || leaf.ends_with(".crdownload") {
                self.pending = true;
            } else if !leaf.is_empty() && !leaf.starts_with('.') {
                self.download = Some(file);
                self.pending = false;
            }
        }
        if !new_tab && let Some(tab) = self.tabs.last_mut() {
            tab.history.push(page);
            return tab.id;
        }
        self.next_tab += 1;
        self.tabs.push(Tab {
            id: self.next_tab,
            history: vec![page],
        });
        self.next_tab
    }

    fn page(&self) -> Result<&Page> {
        Ok(self.tabs.last().context("no open page")?.current())
    }

    fn resolve(&self, input: &Value) -> Result<usize> {
        let id = input["ref"].as_str().context("missing ref")?.trim();
        let id = id.strip_prefix(['e', 'E']).unwrap_or(id);
        let number = if let Some((epoch, number)) = id.split_once('-') {
            ensure!(epoch == self.generation.to_string(), "expired ref");
            number
        } else {
            id
        };
        let index = number.parse::<usize>()?.checked_sub(1).context("bad ref")?;
        self.refs.get(index).copied().context("stale ref")
    }

    fn apply(
        &mut self,
        verb: &str,
        input: &Value,
        navigation: &mut Option<(Url, bool)>,
    ) -> Result<Value> {
        let tab = self.tabs.last().context("no open page")?;
        match verb {
            "tabs" => {
                let tabs: Vec<_> = self.tabs.iter().map(|t| {
                    json!({"tab":t.id,"title":t.current().fixture.title,"url":t.current().url.as_str()})
                }).collect();
                return Ok(json!({"ok":true,"active":tab.id,"tabs":tabs}));
            }
            "switch" => {
                let index = self
                    .tabs
                    .iter()
                    .position(|t| Some(t.id) == input["tab"].as_u64())
                    .context("tab missing")?;
                let next = self.tabs.remove(index);
                self.tabs.push(next);
                self.refs.clear();
            }
            "close_tab" => {
                self.tabs.pop();
                self.refs.clear();
            }
            "back" => {
                ensure!(tab.history.len() > 1, "no history");
                self.tabs.last_mut().unwrap().history.pop();
                self.refs.clear();
            }
            "read" => {
                self.generation += 1;
                self.refs.clear();
                return Ok(tab.current().outline(self.generation, &mut self.refs));
            }
            "download" => {
                let file = self.download.as_ref().context("no download")?;
                checked_bytes(&file.data, MAX_DOWNLOAD)?;
                let name = filename(&file.name);
                return Ok(json!({"ok":true,"text":name,"file":{"name":name,"data":file.data}}));
            }
            _ => {
                let index = match verb {
                    "click" | "type" | "fill" | "upload" => Some(self.resolve(input)?),
                    _ => None,
                };
                let page = self.tabs.last_mut().unwrap().history.last_mut().unwrap();
                return page.act(verb, input, index, navigation);
            }
        }
        Ok(json!({"ok":true}))
    }
}

fn filename(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = leaf.chars().filter(|c| !c.is_control()).collect();
    let name = clean.trim().trim_start_matches('.');
    if name.is_empty() {
        "upload".into()
    } else {
        name.chars().take(120).collect()
    }
}

fn checked_bytes(encoded: &str, limit: usize) -> Result<usize> {
    // Reject oversized requests before allocating a decode buffer.
    ensure!(encoded.len() <= limit.div_ceil(3) * 4, "file limit");
    let size = STANDARD.decode(encoded)?.len();
    ensure!(size <= limit, "file limit");
    Ok(size)
}

impl Page {
    fn hit_target(&self, x: f64, y: f64) -> Option<usize> {
        self.fixture.elements.iter().rposition(|n| n.hit(x, y))
    }

    fn activate(&mut self, index: usize) -> Result<Option<(Url, bool)>> {
        let node = &mut self.fixture.elements[index];
        ensure!(!node.disabled && !node.protected(), "inaccessible field");
        let destination = if let Some(link) = &node.href {
            Some((site(self.url.join(link)?)?, node.target == "_blank"))
        } else {
            None
        };
        self.focus = Some(index);
        self.selected = false;
        match node.role.as_str() {
            "checkbox" => node.checked = !node.checked,
            "radio" => node.checked = true,
            _ => {}
        }
        Ok(destination)
    }

    fn focused(&self) -> Result<usize> {
        self.focus.context("no focus")
    }

    fn insert(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let index = self.focused()?;
        let node = &mut self.fixture.elements[index];
        ensure!(node.editable(), "not editable");
        let value = node.value.get_or_insert_default();
        let before = if self.selected {
            0
        } else {
            value.chars().count()
        };
        ensure!(before + text.chars().count() <= MAX_TEXT, "text limit");
        if self.selected {
            value.clear();
            self.selected = false;
        }
        value.push_str(text);
        Ok(())
    }

    fn act(
        &mut self,
        verb: &str,
        input: &Value,
        index: Option<usize>,
        navigation: &mut Option<(Url, bool)>,
    ) -> Result<Value> {
        match verb {
            "click" => {
                let i = index.context("no target")?;
                let target = self.fixture.elements[i]
                    .centre()
                    .and_then(|(x, y)| self.hit_target(x, y))
                    .unwrap_or(i);
                *navigation = self.activate(target)?;
            }
            "input_click" => {
                let x = input["x"].as_f64().context("missing point")?;
                let y = input["y"].as_f64().context("missing point")?;
                ensure!(
                    (0.0..=10_000.0).contains(&x) && (0.0..=10_000.0).contains(&y),
                    "bad point"
                );
                let target = self
                    .hit_target(x, y + self.scroll)
                    .context("missing hit target")?;
                *navigation = self.activate(target)?;
            }
            "type" | "fill" => {
                let index = index.context("no target")?;
                let field = if verb == "type" { "text" } else { "value" };
                let text = input[field].as_str().context("missing text")?;
                let node = &mut self.fixture.elements[index];
                ensure!(
                    node.editable() && text.chars().count() <= MAX_TEXT,
                    "bad input"
                );
                node.value = Some(text.to_owned());
                self.focus = Some(index);
                self.selected = false;
                if input["submit"] == true {
                    *navigation = self.activate(index)?;
                }
            }
            "input_type" => self.insert(input["text"].as_str().context("missing text")?)?,
            "press" | "input_key" => {
                let key = Key::parse(input["key"].as_str().context("missing key")?)?;
                *navigation = self.press(&key)?;
                return Ok(json!({"ok":true,"ref":input["ref"],"key_event":key}));
            }
            "scroll" | "input_scroll" => {
                let delta = input["dy"]
                    .as_f64()
                    .unwrap_or(600.0)
                    .clamp(-20_000.0, 20_000.0);
                self.scroll = (self.scroll + delta).max(0.0);
                return Ok(json!({"ok":true,"scroll":self.scroll}));
            }
            "upload" => {
                let node = &mut self.fixture.elements[index.context("no target")?];
                ensure!(
                    node.kind.eq_ignore_ascii_case("file") && !node.disabled && !node.protected(),
                    "not file input"
                );
                let data = input["data"].as_str().context("missing data")?.trim();
                let size = checked_bytes(data, MAX_UPLOAD)?;
                let name = filename(input["name"].as_str().unwrap_or_default());
                node.value = Some(name.clone());
                return Ok(json!({"ok":true,"name":name,"size":size}));
            }
            "screenshot" => {
                let image = self.fixture.image.as_ref().context("no synthetic image")?;
                ensure!(
                    !self.fixture.elements.iter().any(Node::protected)
                        && image.len() <= MAX_IMAGE
                        && STANDARD.decode(image)?.starts_with(&[255, 216]),
                    "unavailable image"
                );
                return Ok(json!({"ok":true,"image":image}));
            }
            _ => bail!("unknown browser command"),
        }
        Ok(json!({"ok":true,"ref":input["ref"]}))
    }

    fn press(&mut self, event: &Key) -> Result<Option<(Url, bool)>> {
        if event.shortcut() {
            if event.key.eq_ignore_ascii_case("a") {
                self.selected = true;
            }
            return Ok(None);
        }
        match event.key.as_str() {
            "Tab" => {
                let fields: Vec<_> = self
                    .fixture
                    .elements
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.actionable() && !n.disabled && !n.protected())
                    .map(|(i, _)| i)
                    .collect();
                let current = fields.iter().position(|&i| Some(i) == self.focus);
                let count = fields.len();
                if count > 0 {
                    let next = match (current, event.shifted()) {
                        (Some(i), true) => (i + count - 1) % count,
                        (Some(i), false) => (i + 1) % count,
                        (None, true) => count - 1,
                        (None, false) => 0,
                    };
                    self.focus = Some(fields[next]);
                }
                self.selected = false;
            }
            "Escape" => {
                self.focus = None;
                self.selected = false;
            }
            "Enter" if self.focus.is_some() => return self.activate(self.focused()?),
            " " if self
                .focus
                .is_some_and(|i| !self.fixture.elements[i].editable()) =>
            {
                return self.activate(self.focused()?);
            }
            "Backspace" | "Delete" => {
                if !self
                    .focus
                    .is_some_and(|i| self.fixture.elements[i].editable())
                {
                    return Ok(None);
                }
                let index = self.focused()?;
                let node = &mut self.fixture.elements[index];
                let value = node.value.get_or_insert_default();
                if self.selected {
                    value.clear();
                } else if event.key == "Backspace" {
                    value.pop();
                }
                self.selected = false;
            }
            _ => {
                if let Some(text) = &event.text
                    && self
                        .focus
                        .is_some_and(|i| self.fixture.elements[i].editable())
                {
                    self.insert(text)?;
                } else {
                    self.selected = false;
                }
            }
        }
        Ok(None)
    }
}
