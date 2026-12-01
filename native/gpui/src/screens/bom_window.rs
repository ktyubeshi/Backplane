use std::{
    collections::VecDeque,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use backplane_spreadsheet::{
    CellValue, Column, MenuLabels, Palette, Paste, PasteError, Row, RowPicked, Spreadsheet,
};
use gpui::{prelude::*, *};
use serde_json::{Value, json};

use super::{mgmt_bom as bom, settings::Secret};
use crate::{
    Backplane,
    hub::Command,
    i18n::{tf, trs},
    theme,
};

pub(super) fn open_button(light: bool, cx: &Context<Backplane>) -> impl IntoElement {
    let label = tf("gpui.mgmt.bom.window.open", &[]);
    crate::ui::with_rect(div().id("bom-open-window"), || "bom:open-window".into())
        .size(crate::scale::tpx(22.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus(|el| el.border_1().border_color(theme::color(light, "accent")))
        .hover(|el| el.bg(theme::color(light, "raise")))
        .tooltip(crate::keys::tip(&label, "", light))
        .child(crate::art::icon(
            "external-link",
            14.,
            theme::color(light, "text"),
        ))
        .on_click(cx.listener(|app, _, _, cx| open(app, cx)))
        .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
            let key = &event.keystroke;
            if !key.modifiers.modified() && matches!(key.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                open(app, cx);
            }
        }))
}

fn open(app: &mut Backplane, cx: &mut Context<Backplane>) {
    let m = &app.screens.mgmt;
    let digest = m.digest.clone();
    if digest.is_empty() {
        return;
    }
    if let Some(handle) = m.bom_windows.get(&digest).copied()
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let project = m.project.clone();
    let data = m.data("bom");
    let light = app.light();
    let font = app.local.font.clone();
    let highlight_on_selection = app.local.bom_highlight_on_selection;
    let title = tf("review.bom", &[]);
    let file = project.rsplit(['/', '\\']).next().unwrap_or("");
    let name = Path::new(file)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let name = crate::streamer::project_file_shown(name);
    let title = crate::streamer::shown(&format!("{title} — {name}"));
    let mut options =
        crate::window_options(Bounds::centered(None, size(px(1150.), px(680.)), cx), title);
    options.window_min_size = Some(size(px(480.), px(280.)));
    let owner = cx.entity();
    let close_owner = owner.downgrade();
    let key = digest.clone();
    let tx = app.tx.clone();
    let result = cx.open_window(options, move |window, cx| {
        let close_key = key.clone();
        let pane = cx.new(|cx| {
            BomWindow::new(
                &owner,
                key,
                project,
                tx,
                data,
                light,
                font,
                highlight_on_selection,
                window,
                cx,
            )
        });
        let close_pane = pane.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if close_pane
                .upgrade()
                .is_some_and(|pane| pane.read(cx).pending.is_some())
            {
                return false;
            }
            forget(&close_owner, &close_key, cx);
            true
        });
        pane
    });
    match result {
        Ok(handle) => {
            app.screens.mgmt.bom_windows.insert(digest, handle);
        }
        Err(error) => {
            app.screens.mgmt.error = tf(
                "gpui.mgmt.bom.window.failed",
                &[("error", error.to_string().into())],
            );
            cx.notify();
        }
    }
}

fn forget(owner: &WeakEntity<Backplane>, digest: &str, cx: &mut App) {
    let _ = owner.update(cx, |app, _| app.screens.mgmt.bom_windows.remove(digest));
}

fn palette(light: bool) -> Palette {
    let color = |name| theme::color(light, name);
    Palette {
        background: color("bg"),
        header: color("panel"),
        text: color("text"),
        muted: color("dim"),
        line: color("line"),
        selection: color("raise"),
        active: color("accent"),
    }
}

// Field keys are from the hub. The column order also determines clipboard order.
const COLUMNS: &[(&str, &str, f32)] = &[
    ("qty", "Qty", 72.),
    ("refs", "Refs", 170.),
    ("value", "Value", 116.),
    ("footprint", "Footprint", 245.),
    ("mpn", "MPN", 168.),
    ("stock", "Stock", 92.),
    ("price", "Price", 88.),
    ("class", "Class", 96.),
    ("fab", "Fab PN", 100.),
    ("mfr", "Manufacturer", 146.),
    ("dnp", "DNP", 94.),
]; // i18n-ok: column labels go through trs

fn editable(field: &str) -> bool {
    matches!(field, "value" | "mpn" | "fab")
}

fn rows(data: &Value, grouped: bool) -> Vec<Row> {
    data["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|line| {
            let stock = &line["stock"];
            let cells: Vec<CellValue> = COLUMNS
                .iter()
                .map(|&(field, _, _)| {
                    let text = match field {
                        "refs" if grouped => bom::refs_text(line),
                        "refs" => String::new(),
                        "qty" => line[field]
                            .as_u64()
                            .map(|qty| qty.to_string())
                            .unwrap_or_default(),
                        "stock" => bom::stock_words(stock).unwrap_or_default(),
                        "price" => stock["price"].as_f64().map(bom::money).unwrap_or_default(),
                        "class" => stock["class"].as_str().map(trs).unwrap_or_default(),
                        "dnp" if line[field] == true => tf("gpui.mgmt.bom.dnp", &[]),
                        _ => line[field].as_str().unwrap_or_default().to_owned(),
                    };
                    let number = match field {
                        "qty" => line[field].as_f64(),
                        "stock" => stock["stock"].as_f64().filter(|&count| count >= 0.),
                        "price" => stock["price"].as_f64(),
                        _ => None,
                    };
                    CellValue::numeric(text, number)
                })
                .collect();
            if grouped {
                vec![Row {
                    key: line["id"].as_str().unwrap_or_default().to_owned(),
                    cells,
                }]
            } else {
                line["refs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|reference| {
                        let mut cells = cells.clone();
                        cells[0] = CellValue::numeric("1".into(), Some(1.));
                        cells[1] = reference.to_owned().into();
                        Row {
                            key: reference.to_owned(),
                            cells,
                        }
                    })
                    .collect()
            }
        })
        .collect()
}

// WSLg can show the client even when no Linux file chooser portal is running.
#[cfg(target_os = "linux")]
fn windows_export_path() -> Result<Option<std::path::PathBuf>, String> {
    use std::process::Command;
    let script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
$dialog = [Windows.Forms.SaveFileDialog]::new()
$dialog.FileName = 'BOM.tsv'
$dialog.DefaultExt = 'tsv'
$dialog.Filter = 'TSV (*.tsv)|*.tsv'
try {
    if ($dialog.ShowDialog() -eq [Windows.Forms.DialogResult]::OK) {
        [Console]::Write($dialog.FileName)
    }
} finally { $dialog.Dispose() }
"#;
    let run = |command: &mut Command| -> Result<String, String> {
        let output = command.output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "{}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout).map_err(|e| e.to_string())
    };
    let path = run(Command::new("powershell.exe").args([
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-WindowStyle",
        "Hidden",
        "-Command",
        script,
    ]))?;
    if path.is_empty() {
        return Ok(None);
    }
    let linux_path = run(Command::new("wslpath").args(["-u", &path]))?;
    Ok(Some(std::path::PathBuf::from(
        linux_path.trim_end_matches('\n'),
    )))
}

const PASTE_PREFIX: u64 = 0x424f_4d50_0000_0000;
static NEXT_PASTE: AtomicU64 = AtomicU64::new(0);

pub(super) fn paste_answered(app: &Backplane, tag: u64, reply: &Value, cx: &mut App) -> bool {
    if tag & 0xffff_ffff_0000_0000 != PASTE_PREFIX {
        return false;
    }
    for handle in app.screens.mgmt.bom_windows.values().copied() {
        if handle
            .update(cx, |pane, _, cx| pane.paste_answered(tag, reply, cx))
            .unwrap_or(false)
        {
            break;
        }
    }
    true
}

struct Write {
    refs: Value,
    field: &'static str,
    value: String,
}

struct PendingPaste {
    rest: VecDeque<Write>,
    total: usize,
    done: usize,
    deferred: bool,
    tag: u64,
    timeout: Option<Task<()>>,
}

pub(super) struct BomWindow {
    digest: String,
    owner: WeakEntity<Backplane>,
    table: Entity<Spreadsheet>,
    data: Value,
    light: bool,
    font: String,
    grouped: bool,
    preset: Option<bool>,
    query: String,
    search: Entity<super::composer::Composer>,
    line_index: std::collections::HashMap<String, usize>,
    base: Value,
    info_revision: Option<u64>,
    connection: Option<u64>,
    page: Option<u64>,
    overflow: Vec<Value>,
    seen_probe: String,
    seen_main: Option<String>,
    highlight_on_selection: bool,
    _updates: Subscription,
    _paste_input: Subscription,
    _watch: Task<()>,
    project: String,
    tx: tokio::sync::mpsc::Sender<Command>,
    pending: Option<PendingPaste>,
    notice: Option<(bool, String)>,
}

impl BomWindow {
    fn new(
        owner: &Entity<Backplane>,
        digest: String,
        project: String,
        tx: tokio::sync::mpsc::Sender<Command>,
        data: Value,
        light: bool,
        font: String,
        highlight_on_selection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let columns = COLUMNS
            .iter()
            .map(|&(field, label, width)| Column {
                label: if label == "Manufacturer" {
                    tf("gpui.mgmt.bom.window.manufacturer", &[])
                } else {
                    trs(label)
                },
                width: crate::scale::tpx(width),
                editable: editable(field),
                hatched: field == "footprint",
            })
            .collect();
        let table = cx.new(|cx| {
            Spreadsheet::new(
                columns,
                rows(&data, true),
                palette(light),
                crate::scale::tpx(25.),
                crate::scale::tpx(11.),
                MenuLabels {
                    ascending: tf("gpui.mgmt.bom.window.ascending", &[]),
                    descending: tf("gpui.mgmt.bom.window.descending", &[]),
                    original_order: tf("gpui.mgmt.bom.window.original", &[]),
                    select_all: tf("gpui.select.all", &[]),
                    deselect_all: tf("gpui.mgmt.bom.window.deselect", &[]),
                    blank: tf("gpui.mgmt.bom.window.blank", &[]),
                    no_matches: tf("gpui.mgmt.bom.nomatch", &[]),
                    copy: tf("gpui.mgmt.bom.window.copy", &[]),
                    paste: tf("gpui.mgmt.bom.window.paste", &[]),
                },
                cx,
            )
        });
        table.read(cx).focus(window);
        let mut count = table.read(cx).visible_count();
        cx.observe(&table, move |_, table, cx| {
            let next = table.read(cx).visible_count();
            if next != count {
                count = next;
                cx.notify();
            }
        })
        .detach();
        let updates = cx.observe(owner, |this, owner, cx| this.sync(owner, cx));
        let paste_input = cx.subscribe(&table, |this, _, paste: &Paste, cx| {
            this.start_paste(paste, cx)
        });
        // Renew the hub's 30-minute watch while the project is visible here.
        let (watch_tx, watch_project) = (tx.clone(), project.clone());
        let watch = cx.spawn(async move |_, cx| {
            loop {
                if watch_tx
                    .send(Command::Rpc(
                        "mgmt.watch".into(),
                        Secret(json!({"project": watch_project})),
                        "bom-window-watch",
                    ))
                    .await
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(10 * 60))
                    .await;
            }
        });
        let search = cx.new(|cx| super::composer::Composer::with_context(cx, "AskInput"));
        search.update(cx, |input, _| input.set_placeholder(&trs("Filter")));
        cx.observe(&search, |this, input, cx| {
            let query = input.read(cx).content.to_string();
            if query != this.query {
                this.query = query;
                this.apply_filter(cx);
            }
        })
        .detach();
        cx.subscribe(&table, |this, table, event: &RowPicked, cx| {
            if !event.activated && !table.read(cx).row_mode() && !this.highlight_on_selection {
                return;
            }
            let Some((line, refs)) = this.target(&event.key) else {
                return;
            };
            let id = line["id"].as_str().unwrap_or("").to_owned();
            let _ = this.owner.update(cx, |app, cx| {
                if app.screens.mgmt.digest == this.digest {
                    this.seen_main = Some(id.clone());
                    bom::select_refs(app, &id, refs, event.activated, cx);
                }
            });
        })
        .detach();
        let mut pane = Self {
            grouped: true,
            preset: None,
            query: String::new(),
            search,
            line_index: Self::index(&data),
            base: data.clone(),
            info_revision: None,
            connection: None,
            page: None,
            overflow: Vec::new(),
            seen_probe: String::new(),
            seen_main: None,
            highlight_on_selection,
            digest,
            owner: owner.downgrade(),
            table,
            data,
            light,
            font,
            _updates: updates,
            _paste_input: paste_input,
            _watch: watch,
            project,
            tx,
            pending: None,
            notice: None,
        };
        pane.next_page(cx);
        pane
    }

    fn next_page(&mut self, cx: &mut Context<Self>) {
        if self.base["more"].as_u64().unwrap_or(0) <= self.overflow.len() as u64
            || !self.base["revision"].is_u64()
        {
            return;
        }
        let tag = PASTE_PREFIX | (NEXT_PASTE.fetch_add(1, Ordering::Relaxed) & 0xffff_ffff);
        self.page = Some(tag);
        let args = json!({"project":self.project,"revision":self.base["revision"],"offset":self.overflow.len()});
        let tx = self.tx.clone();
        cx.spawn(async move |this, cx| {
            if tx
                .send(Command::Ask("mgmt.bom.page".into(), args, tag))
                .await
                .is_err()
            {
                let _ = this.update(cx, |this, cx| this.page_error(tag, cx));
            }
        })
        .detach();
    }
    fn page_error(&mut self, tag: u64, cx: &mut Context<Self>) {
        if self.page == Some(tag) {
            self.page = None;
            self.notice = Some((false, tf("gpui.mgmt.bom.window.incomplete", &[])));
            cx.notify();
        }
    }
    fn index(data: &Value) -> std::collections::HashMap<String, usize> {
        data["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .flat_map(|(i, l)| {
                l["refs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .chain(l["id"].as_str())
                    .map(move |r| (r.to_owned(), i))
            })
            .collect()
    }
    fn target(&self, key: &str) -> Option<(&Value, Value)> {
        let line = self.data["lines"].get(*self.line_index.get(key)?)?;
        Some((
            line,
            if self.grouped {
                line["refs"].clone()
            } else {
                json!([key])
            },
        ))
    }
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.set_rows(rows(&self.data, self.grouped), cx)
        });
        cx.notify();
    }
    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let dnp = COLUMNS.iter().position(|c| c.0 == "dnp").unwrap();
        self.table.update(cx, |table, cx| {
            table.filter(
                &self.query,
                self.preset.map(|unmounted| (dnp, unmounted)),
                cx,
            )
        });
        cx.notify();
    }

    fn export(&self, cx: &mut Context<Self>) {
        let tsv = self.table.read(cx).table_tsv();
        let picker = cx.prompt_for_new_path(
            &crate::viewers::downloads::downloads_folder(),
            Some("BOM.tsv"),
        );
        cx.spawn(async move |this, cx| {
            let picked = match picker.await {
                Ok(Ok(path)) => Ok(path),
                #[cfg(target_os = "linux")]
                Ok(Err(_)) if std::env::var_os("WSL_DISTRO_NAME").is_some() => {
                    cx.background_executor()
                        .spawn(async { windows_export_path() })
                        .await
                }
                Ok(Err(e)) => Err(e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let result = match picked {
                Ok(Some(path)) => {
                    cx.background_executor()
                        .spawn(async move {
                            std::fs::write(&path, tsv)
                                .map(|_| path)
                                .map_err(|e| e.to_string())
                        })
                        .await
                }
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(match result {
                    Ok(path) => (
                        true,
                        tf(
                            "gpui.mgmt.bom.window.export.saved",
                            &[("path", path.display().to_string().into())],
                        ),
                    ),
                    Err(why) => (
                        false,
                        tf("gpui.mgmt.bom.window.export.failed", &[("why", why.into())]),
                    ),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn start_paste(&mut self, paste: &Paste, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let result = self.paste_plan(paste);
        let rest = match result {
            Ok(rest) if rest.is_empty() => {
                self.notice = Some((true, trs("Nothing to change.")));
                cx.notify();
                return;
            }
            Ok(rest) => rest,
            Err(key) => {
                self.notice = Some((false, tf(key, &[])));
                cx.notify();
                return;
            }
        };
        self.notice = None;
        self.pending = Some(PendingPaste {
            total: rest.len(),
            rest,
            done: 0,
            deferred: false,
            tag: 0,
            timeout: None,
        });
        self.send_next(cx);
    }

    fn paste_plan(&self, paste: &Paste) -> Result<VecDeque<Write>, &'static str> {
        let cells = paste.0.as_ref().map_err(|err| match err {
            PasteError::InvalidText => "gpui.mgmt.bom.window.paste.invalid",
            PasteError::OutOfRange => "gpui.mgmt.bom.window.paste.range",
            PasteError::ReadOnly => "gpui.mgmt.bom.window.paste.readonly",
        })?;
        let mut writes = VecDeque::new();
        for cell in cells {
            let field = COLUMNS[cell.column].0;
            let (line, refs) = self
                .target(&cell.row_key)
                .ok_or("gpui.mgmt.bom.window.paste.changed")?;
            let value = cell.text.trim();
            if value.contains(['\r', '\n', '\0']) || value.len() > 200 {
                return Err("gpui.mgmt.bom.window.paste.value");
            }
            if bom::edit_value(line, field) != value {
                writes.push_back(Write {
                    refs,
                    field,
                    value: value.to_owned(),
                });
            }
        }
        Ok(writes)
    }

    fn send_next(&mut self, cx: &mut Context<Self>) {
        let Some(paste) = &mut self.pending else {
            return;
        };
        if let Some(write) = paste.rest.pop_front() {
            let tag = PASTE_PREFIX | (NEXT_PASTE.fetch_add(1, Ordering::Relaxed) & 0xffff_ffff);
            let args = json!({"project": self.project, "refs": write.refs, "field": write.field, "value": write.value});
            if self
                .tx
                .try_send(Command::Ask("mgmt.bom.edit".into(), args, tag))
                .is_err()
            {
                self.paste_failed(&tf("gpui.mgmt.bom.window.paste.unavailable", &[]), cx);
                return;
            }
            paste.tag = tag;
            paste.timeout = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(90))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.pending.as_ref().is_some_and(|p| p.tag == tag) {
                        this.paste_failed(&tf("gpui.mgmt.bom.window.paste.timeout", &[]), cx);
                    }
                });
            }));
        } else if let Some(done) = self.pending.take() {
            let key = if done.deferred {
                "gpui.mgmt.bom.window.paste.deferred"
            } else {
                "gpui.mgmt.bom.window.paste.done"
            };
            self.notice = Some((true, tf(key, &[("n", (done.done as u64).into())])));
        }
        cx.notify();
    }

    fn paste_answered(&mut self, tag: u64, reply: &Value, cx: &mut Context<Self>) -> bool {
        if self.page == Some(tag) {
            let Some(lines) = reply["result"]["lines"]
                .as_array()
                .filter(|ls| !ls.is_empty())
            else {
                self.page_error(tag, cx);
                return true;
            };
            self.page = None;
            self.overflow.extend(lines.iter().cloned());
            if self.overflow.len() as u64 >= self.base["more"].as_u64().unwrap_or(0) {
                self.data["lines"]
                    .as_array_mut()
                    .unwrap()
                    .append(&mut self.overflow);
                self.data["more"] = json!(0);
                self.line_index = Self::index(&self.data);
                self.rebuild(cx);
            } else {
                self.next_page(cx);
            }
            return true;
        }
        let Some(paste) = self.pending.as_mut().filter(|p| p.tag == tag) else {
            return false;
        };
        if reply["ok"] == true {
            paste.done += 1;
            paste.deferred |= reply["result"]["deferred"].as_u64().unwrap_or(0) > 0;
            self.send_next(cx);
        } else {
            self.paste_failed(&crate::hub::rpc_error(reply), cx);
        }
        true
    }

    fn paste_failed(&mut self, error: &str, cx: &mut Context<Self>) {
        let Some(paste) = self.pending.take() else {
            return;
        };
        self.notice = Some((
            false,
            tf(
                "gpui.mgmt.bom.window.paste.failed",
                &[
                    ("n", (paste.done as u64).into()),
                    ("error", error.to_owned().into()),
                ],
            ),
        ));
        cx.notify();
    }

    fn sync(&mut self, owner: Entity<Backplane>, cx: &mut Context<Self>) {
        let follow = owner.read(cx).local.bom_highlight_on_selection;
        if self.highlight_on_selection != follow {
            self.highlight_on_selection = follow;
            cx.notify();
        }
        let app = owner.read(cx);
        let light = app.light();
        let epoch = app.screens.mgmt.connection_epoch;
        let reconnected = self
            .connection
            .replace(epoch)
            .is_some_and(|old| old != epoch);
        let data = app.screens.mgmt.data_for("bom", &self.digest);
        let revision = app.screens.mgmt.info_revision;
        let changed = self.info_revision != Some(revision) || self.base.is_null() != data.is_null();
        self.info_revision = Some(revision);
        let data = (changed && &self.base != data).then(|| data.clone());
        if self.font != app.local.font {
            self.font.clone_from(&app.local.font);
            cx.notify();
        }
        if let Some(data) = data {
            self.base = data.clone();
            self.line_index = Self::index(&data);
            self.data = data;
            self.page = None;
            self.overflow.clear();
            self.rebuild(cx);
            self.next_page(cx);
            cx.notify();
        } else if reconnected && self.data["more"].as_u64().unwrap_or(0) > 0 {
            self.next_page(cx);
        }
        let app = owner.read(cx);
        if self.table.read(cx).row_mode() && app.screens.mgmt.digest == self.digest {
            let main = app.screens.mgmt.bom.sel.as_deref();
            let probe = app.data["thread"]["viewer"]["probe"].as_str().unwrap_or("");
            let mut key = None;
            if main != self.seen_main.as_deref() {
                self.seen_main = main.map(str::to_owned);
                key = self.seen_main.clone();
            }
            if probe != self.seen_probe {
                self.seen_probe = probe.to_owned();
                let card = super::plot::card(probe);
                if probe.is_empty() && key.is_none() {
                    self.table.update(cx, |table, cx| table.clear_pick(cx));
                }
                if let Some(card) = card {
                    if let Some((_, r)) =
                        card.rows.iter().find(|(k, _)| k == "ref" || k == "symbol")
                    {
                        if let Some(i) = self.line_index.get(r) {
                            key = Some(if self.grouped {
                                self.data["lines"][*i]["id"]
                                    .as_str()
                                    .unwrap_or(r)
                                    .to_owned()
                            } else {
                                r.clone()
                            });
                        }
                    }
                }
            }
            if let Some(key) = key {
                self.table.update(cx, |t, cx| t.show_key(&key, cx));
            }
        }
        if self.light != light {
            self.light = light;
            self.table
                .update(cx, |table, cx| table.set_palette(palette(light), cx));
            cx.notify();
        }
    }
}

impl Render for BomWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = &self.data;
        let color = |name| theme::color(self.light, name);
        let count = data["lines"].as_array().map_or(0, Vec::len) as u64;
        let more = data["more"].as_u64().unwrap_or(0);
        let layout = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color("bg"))
            .text_color(color("text"))
            .text_size(crate::scale::tpx(12.))
            .font_family(self.font.clone())
            .line_height(crate::scale::tpx(20.))
            .on_action(
                cx.listener(|this, _: &crate::keys::CloseWindow, window, cx| {
                    if this.pending.is_none() {
                        forget(&this.owner, &this.digest, cx);
                        window.remove_window();
                    }
                }),
            );
        let status = (!data.is_null()).then(|| {
            let summary = tf(
                "gpui.mgmt.bom.summary",
                &[
                    ("parts", data["parts"].as_u64().unwrap_or(0).into()),
                    ("lines", (count + more).into()),
                ],
            );
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .px_3()
                .py_1()
                .gap_3()
                .border_t_1()
                .border_color(color("rule"))
                .text_color(color("dim"))
                .text_size(crate::scale::tpx(11.))
                .child(summary)
                .child(tf(
                    "gpui.mgmt.bom.window.visible",
                    &[("n", (self.table.read(cx).visible_count() as u64).into())],
                ))
                .child(if data["source"] == "kicad" {
                    tf("history.live", &[])
                } else {
                    tf("gpui.mgmt.bom.saved.state", &[])
                })
                .children(bom::cost_text(data).map(|cost| div().child(cost)))
        });
        let button = |id: &'static str, key| {
            div()
                .id(id)
                .px_2()
                .border_1()
                .border_color(color("line"))
                .text_size(crate::scale::tpx(11.))
                .child(tf(key, &[]))
                .when(count > 0, |el| {
                    el.cursor_pointer().hover(|el| el.bg(color("raise")))
                })
                .when(count == 0, |el| el.text_color(color("dim")))
        };
        let (horizontal, vertical) = self.table.read(cx).handles();
        let row_mode = self.table.read(cx).row_mode();
        layout
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(color("rule"))
                    .child(
                        button("export-table", "gpui.mgmt.bom.window.export")
                            .when(count > 0, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| this.export(cx)))
                            }),
                    )
                    .child(
                        button("copy-table", "gpui.mgmt.bom.window.copy.table").when(
                            count > 0,
                            |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        this.table.read(cx).table_tsv(),
                                    ));
                                    this.notice =
                                        Some((true, tf("gpui.mgmt.bom.window.copied", &[])));
                                    cx.notify();
                                }))
                            },
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(
                        button(
                            "selection-mode",
                            if row_mode {
                                "gpui.mgmt.bom.window.rows"
                            } else {
                                "gpui.mgmt.bom.window.cells"
                            },
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.table.update(cx, |t, cx| {
                                t.toggle_mode(cx);
                                t.focus(window)
                            });
                            cx.notify();
                        })),
                    )
                    .child(
                        button(
                            "highlight-mode",
                            if self.highlight_on_selection {
                                "gpui.mgmt.bom.highlight.selection"
                            } else {
                                "gpui.mgmt.bom.highlight.double"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.owner.update(cx, bom::toggle_highlight);
                        })),
                    )
                    .child(
                        button(
                            "refs-mode",
                            if self.grouped {
                                "gpui.mgmt.bom.window.grouped"
                            } else {
                                "gpui.mgmt.bom.window.individual"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let group = this
                                .table
                                .read(cx)
                                .picked_key()
                                .and_then(|k| this.line_index.get(k))
                                .and_then(|i| this.data["lines"][*i]["id"].as_str())
                                .map(str::to_owned);
                            this.grouped = !this.grouped;
                            this.rebuild(cx);
                            if let Some(group) = group {
                                this.table.update(cx, |t, cx| t.show_key(&group, cx));
                            }
                        })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .border_1()
                            .border_color(color("line"))
                            .children(
                                [
                                    (None, "gpui.mgmt.bom.window.all"),
                                    (Some(false), "gpui.mgmt.bom.window.fitted"),
                                    (Some(true), "gpui.mgmt.bom.window.unfitted"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, (preset, key))| {
                                    let selected = self.preset == preset;
                                    let ink = color(if selected { "accent" } else { "dim" });
                                    let ring = div()
                                        .size(crate::scale::tpx(10.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(ink)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(selected, |el| {
                                            el.child(
                                                div()
                                                    .size(crate::scale::tpx(4.))
                                                    .rounded_full()
                                                    .bg(ink),
                                            )
                                        });
                                    div()
                                        .id(("bom-preset", i))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .px_2()
                                        .cursor_pointer()
                                        .text_size(crate::scale::tpx(11.))
                                        .when(i != 0, |el| {
                                            el.border_l_1().border_color(color("line"))
                                        })
                                        .when(selected, |el| el.bg(color("raise")).text_color(ink))
                                        .when(!selected, |el| el.hover(|el| el.bg(color("raise"))))
                                        .child(ring)
                                        .child(tf(key, &[]))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.preset != preset {
                                                this.preset = preset;
                                                this.apply_filter(cx);
                                            }
                                        }))
                                }),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(100.))
                            .px_2()
                            .border_1()
                            .border_color(color("line"))
                            .child(self.search.clone()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .pr(px(10.))
                    .pb(px(10.))
                    .child(self.table.clone())
                    .child(super::scrollbar::bar(
                        "bom-vertical",
                        super::scrollbar::Src::Handle(vertical),
                        self.light,
                    ))
                    .child(super::scrollbar::bar(
                        "bom-horizontal",
                        super::scrollbar::Src::Horizontal(horizontal),
                        self.light,
                    ))
                    .relative()
                    .when(count == 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(color("dim"))
                                .child(tf(
                                    if data.is_null() {
                                        "gpui.mgmt.bom.reading"
                                    } else {
                                        "gpui.mgmt.bom.noparts"
                                    },
                                    &[],
                                )),
                        )
                    }),
            )
            .children(self.pending.as_ref().map(|paste| {
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(color("rule"))
                    .text_color(color("dim"))
                    .child(tf(
                        "gpui.mgmt.bom.window.paste.progress",
                        &[
                            ("n", (paste.done as u64).into()),
                            ("total", (paste.total as u64).into()),
                        ],
                    ))
            }))
            .children(self.notice.as_ref().map(|(ok, notice)| {
                div()
                    .flex_shrink_0()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(color("rule"))
                    .text_color(color(if *ok { "dim" } else { "bad" }))
                    .child(notice.clone())
            }))
            .when(more > 0, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_3()
                        .py_1()
                        .border_t_1()
                        .border_color(color("rule"))
                        .text_color(color("dim"))
                        .child(tf("gpui.mgmt.bom.more", &[("n", more.into())])),
                )
            })
            .children(status)
    }
}
