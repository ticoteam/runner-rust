//! Browser simulation. URLs identify fixtures, never request destinations.
mod managed;
mod outline;

pub(super) use managed::Managed;

use super::Integrations;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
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
        self.role == "textbox" && self.kind != "file" && !self.disabled && !self.protected()
    }

    fn hit(&self, x: f64, y: f64) -> bool {
        self.actionable()
            && self.rect.is_some_and(|[left, top, width, height]| {
                (left..left + width).contains(&x) && (top..top + height).contains(&y)
            })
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

fn enabled(services: &Integrations, bot: &str) -> Result<()> {
    let state = services.0.state.lock().unwrap();
    ensure!(
        state.browser != Some(false)
            && state
                .bots
                .as_ref()
                .is_none_or(|bots| bots.iter().any(|id| id == bot)),
        "exit disabled"
    );
    Ok(())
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
            return Ok(json!({"ok":true}));
        }
        enabled(services, bot)?;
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
        let mut grant = services
            .0
            .hub
            .post(
                "runners/me/browser-exit/tunnels",
                &json!({"host":url.host_str(),"port":url.port_or_known_default(),"bot":bot}),
                "",
            )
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
        enabled(services, bot)?;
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
    fn navigate(&mut self, page: Page, new_tab: bool) -> u64 {
        self.refs.clear();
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
        ensure!(number.bytes().all(|b| b.is_ascii_digit()), "bad ref");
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
    let name = clean
        .trim_start_matches(|c: char| c.is_whitespace() || c == '.')
        .trim_end();
    if name.is_empty() {
        "upload".into()
    } else {
        name.chars().take(120).collect()
    }
}

impl Page {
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
            "click" => *navigation = self.activate(index.context("no target")?)?,
            "input_click" => {
                let x = input["x"].as_f64().context("missing point")?;
                let y = input["y"].as_f64().context("missing point")?;
                ensure!(
                    (0.0..=10_000.0).contains(&x) && (0.0..=10_000.0).contains(&y),
                    "bad point"
                );
                let target = self
                    .fixture
                    .elements
                    .iter()
                    .rposition(|n| n.hit(x, y + self.scroll))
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
                let key = input["key"].as_str().context("missing key")?;
                *navigation = self.press(key)?;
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
                    node.kind == "file" && !node.disabled && !node.protected(),
                    "not file input"
                );
                let bytes =
                    STANDARD.decode(input["data"].as_str().context("missing data")?.trim())?;
                ensure!(bytes.len() <= MAX_UPLOAD, "upload limit");
                let name = filename(input["name"].as_str().unwrap_or_default());
                node.value = Some(name.clone());
                return Ok(json!({"ok":true,"name":name,"size":bytes.len()}));
            }
            "download" => {
                let file = self
                    .fixture
                    .downloads
                    .iter()
                    .rev()
                    .find(|file| !file.pending)
                    .context("no download")?;
                ensure!(
                    STANDARD.decode(&file.data)?.len() <= MAX_DOWNLOAD,
                    "download limit"
                );
                let name = filename(&file.name);
                return Ok(json!({"ok":true,"text":name,"file":{"name":name,"data":file.data}}));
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

    fn press(&mut self, key: &str) -> Result<Option<(Url, bool)>> {
        let mut shift = false;
        let mut modifier = false;
        let mut key = key.trim();
        while key != "+"
            && let Some((prefix, rest)) = key.split_once('+')
        {
            match prefix.trim().to_ascii_lowercase().as_str() {
                "shift" => shift = true,
                "alt" | "option" | "ctrl" | "control" | "cmd" | "command" | "meta" => {
                    modifier = true
                }
                _ => bail!("bad modifier"),
            }
            key = rest.trim();
        }
        let lower = key.to_ascii_lowercase();
        if modifier {
            if lower == "a" {
                self.selected = true;
            }
            ensure!(key.chars().count() == 1, "unmodeled shortcut");
            return Ok(None);
        }
        match lower.as_str() {
            "tab" => {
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
                    let next = match (current, shift) {
                        (Some(i), true) => (i + count - 1) % count,
                        (Some(i), false) => (i + 1) % count,
                        (None, true) => count - 1,
                        (None, false) => 0,
                    };
                    self.focus = Some(fields[next]);
                }
                self.selected = false;
            }
            "escape" | "esc" => {
                self.focus = None;
                self.selected = false;
            }
            "enter" | "return" => return self.activate(self.focused()?),
            "space"
                if self
                    .focus
                    .is_some_and(|i| !self.fixture.elements[i].editable()) =>
            {
                return self.activate(self.focused()?);
            }
            "backspace" | "delete" | "del" => {
                let index = self.focused()?;
                let node = &mut self.fixture.elements[index];
                ensure!(node.editable(), "not editable");
                let value = node.value.get_or_insert_default();
                if self.selected {
                    value.clear();
                } else if lower == "backspace" {
                    value.pop();
                }
                self.selected = false;
            }
            "space" => self.insert(" ")?,
            "arrowup" | "up" | "arrowdown" | "down" | "arrowleft" | "left" | "arrowright"
            | "right" | "home" | "end" | "pageup" | "pagedown" => self.selected = false,
            _ if key.chars().count() == 1 => {
                if shift {
                    self.insert(&key.to_uppercase())?;
                } else {
                    self.insert(key)?;
                }
            }
            _ => bail!("unknown key"),
        }
        Ok(None)
    }
}
