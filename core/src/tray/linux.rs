//! StatusNotifierItem, which KDE invented and GNOME shows through the AppIndicator extension that
//! Zorin and Ubuntu bring along. The menu goes over the bus as `com.canonical.dbusmenu`.

use std::{io, time::{Duration, Instant}};

use super::{Alert, STEP, Watch, icon, open_window, switch_off};
use crate::dbus::{Bus, Kind, Message, Value};

const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";

const OPEN: i32 = 1;
const QUIT: i32 = 7;

struct Tray {
    bus: Bus,
    watch: Watch,
    /// The menu changed since the panel last asked.
    revision: u32,
}

pub fn run(watch: Watch) -> io::Result<()> {
    let bus = Bus::session()?;
    let mut tray = Tray { bus, watch, revision: 1 };
    let first = tray.watch.step().unwrap_or_default();
    // Tells when a panel starts, or starts anew after a crash.
    let rule = format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{WATCHER}'");
    tray.bus.call(BUS, "/org/freedesktop/DBus", BUS, "AddMatch", &[Value::text(rule)])?;
    let _ = tray.register();
    for alert in first {
        let _ = tray.notify(&alert);
    }
    let mut next = Instant::now() + STEP;
    loop {
        let left = next.saturating_duration_since(Instant::now());
        if let Some(message) = tray.bus.next(left)? {
            if tray.handle(&message)? {
                return Ok(());
            }
            if Instant::now() < next {
                continue;
            }
        }
        next = Instant::now() + STEP;
        let before = tray.watch.now.lines();
        let Some(alerts) = tray.watch.step() else {
            return Ok(());
        };
        for alert in alerts {
            let _ = tray.notify(&alert);
        }
        if tray.watch.now.lines() != before {
            tray.revision += 1;
            tray.bus.emit(ITEM_PATH, ITEM, "NewIcon", &[])?;
            tray.bus.emit(ITEM_PATH, ITEM, "NewToolTip", &[])?;
            let lines = tray.watch.now.lines();
            let changed = (3..).zip(lines).map(|(id, line)| {
                Value::Struct(vec![Value::I32(id), Value::table([("label", Value::text(line))])])
            });
            let changed = Value::Array("(ia{sv})".into(), changed.collect());
            let removed = Value::Array("(ias)".into(), vec![]);
            tray.bus.emit(MENU_PATH, MENU, "ItemsPropertiesUpdated", &[changed, removed])?;
        }
    }
}

impl Tray {
    fn register(&mut self) -> io::Result<()> {
        // Named by our address on the bus, which is always ours alone.
        self.bus
            .call(WATCHER, "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem", &[Value::text(ITEM_PATH)])
            .map(drop)
    }

    fn notify(&mut self, alert: &Alert) -> io::Result<()> {
        const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
        // Names of programs may hold the few signs that mean formatting here.
        let text = alert.text.replace('&', "&amp;").replace('<', "&lt;");
        let body = [
            Value::text("Strata"),
            Value::U32(0),
            Value::text("strata"),
            Value::text(&alert.title),
            Value::text(text),
            Value::Array("s".into(), vec![]),
            Value::table([("desktop-entry", Value::text("strata"))]),
            Value::I32(-1),
        ];
        self.bus
            .call(NOTIFICATIONS, "/org/freedesktop/Notifications", NOTIFICATIONS, "Notify", &body)
            .map(drop)
    }

    /// Returns true when it is time to go.
    fn handle(&mut self, message: &Message) -> io::Result<bool> {
        if message.kind == Kind::Signal {
            let new_owner = message.body.get(2).and_then(Value::as_str).unwrap_or_default();
            if message.member == "NameOwnerChanged" && !new_owner.is_empty() {
                std::thread::sleep(Duration::from_millis(200));
                let _ = self.register();
            }
            return Ok(false);
        }
        if message.kind != Kind::Call {
            return Ok(false);
        }
        let text = |ix: usize| message.body.get(ix).and_then(Value::as_str).unwrap_or_default().to_string();
        let mut quit = false;
        let answer = match (message.interface.as_str(), message.member.as_str()) {
            (PROPERTIES, "Get") => self.property(&text(0), &text(1)).map(|value| vec![value.variant()]),
            (PROPERTIES, "GetAll") => {
                let names: &[&'static str] = if text(0) == MENU { &MENU_PROPERTIES } else { &ITEM_PROPERTIES };
                let all = names.iter().filter_map(|name| Some((*name, self.property(&text(0), name)?)));
                Some(vec![Value::table(all.collect::<Vec<_>>())])
            }
            ("org.freedesktop.DBus.Introspectable", "Introspect") => Some(vec![Value::text(describe(&message.path))]),
            ("org.freedesktop.DBus.Peer", "Ping") => Some(vec![]),
            (ITEM, "Activate" | "SecondaryActivate") => {
                open_window();
                Some(vec![])
            }
            (ITEM, "ContextMenu" | "Scroll" | "ProvideXdgActivationToken") => Some(vec![]),
            (MENU, "GetLayout") => {
                let parent = message.body.first().and_then(Value::as_f64).unwrap_or(0.0) as i32;
                Some(vec![Value::U32(self.revision), self.layout(parent)])
            }
            (MENU, "GetGroupProperties") => {
                let wanted: Vec<i32> = message
                    .body
                    .first()
                    .map(|ids| ids.items().iter().filter_map(Value::as_f64).map(|id| id as i32).collect())
                    .unwrap_or_default();
                let items = self
                    .items()
                    .into_iter()
                    .filter(|(id, _)| wanted.is_empty() || wanted.contains(id))
                    .map(|(id, properties)| Value::Struct(vec![Value::I32(id), Value::table(properties)]));
                Some(vec![Value::Array("(ia{sv})".into(), items.collect())])
            }
            (MENU, "GetProperty") => {
                let id = message.body.first().and_then(Value::as_f64).unwrap_or(-1.0) as i32;
                let name = text(1);
                self.items()
                    .into_iter()
                    .find(|(item, _)| *item == id)
                    .and_then(|(_, properties)| properties.into_iter().find(|(key, _)| *key == name))
                    .map(|(_, value)| vec![value.variant()])
            }
            (MENU, "Event") => {
                let id = message.body.first().and_then(Value::as_f64).unwrap_or(-1.0) as i32;
                quit = self.event(id, &text(1));
                Some(vec![])
            }
            (MENU, "EventGroup") => {
                for event in message.body.first().map(Value::items).unwrap_or_default() {
                    let fields = event.items();
                    let id = fields.first().and_then(Value::as_f64).unwrap_or(-1.0) as i32;
                    quit |= self.event(id, fields.get(1).and_then(Value::as_str).unwrap_or_default());
                }
                Some(vec![Value::Array("i".into(), vec![])])
            }
            (MENU, "AboutToShow") => Some(vec![Value::Bool(false)]),
            (MENU, "AboutToShowGroup") => {
                Some(vec![Value::Array("i".into(), vec![]), Value::Array("i".into(), vec![])])
            }
            _ => None,
        };
        self.bus.answer(message, answer.as_deref())?;
        Ok(quit)
    }

    fn event(&mut self, id: i32, kind: &str) -> bool {
        if kind != "clicked" {
            return false;
        }
        match id {
            OPEN => open_window(),
            QUIT => {
                switch_off();
                return true;
            }
            _ => {}
        }
        false
    }

    fn property(&self, interface: &str, name: &str) -> Option<Value> {
        if interface == MENU {
            return Some(match name {
                "Version" => Value::U32(3),
                "TextDirection" => Value::text("ltr"),
                "Status" => Value::text("normal"),
                "IconThemePath" => Value::Array("s".into(), vec![]),
                _ => return None,
            });
        }
        let now = &self.watch.now;
        let pictures = || {
            let pictures = [22, 44].map(|size| {
                let bytes = icon(size, now.cpu, now.memory_share());
                let bytes = bytes.into_iter().flatten().map(Value::Byte).collect();
                Value::Struct(vec![
                    Value::I32(size as i32),
                    Value::I32(size as i32),
                    Value::Array("y".into(), bytes),
                ])
            });
            Value::Array("(iiay)".into(), pictures.to_vec())
        };
        let none = || Value::Array("(iiay)".into(), vec![]);
        Some(match name {
            "Category" => Value::text("Hardware"),
            "Id" => Value::text("strata"),
            "Title" => Value::text("Strata"),
            "Status" => Value::text("Active"),
            "WindowId" => Value::I32(0),
            "IconName" | "OverlayIconName" | "AttentionIconName" | "AttentionMovieName" | "IconThemePath" => {
                Value::text("")
            }
            "IconPixmap" => pictures(),
            "OverlayIconPixmap" | "AttentionIconPixmap" => none(),
            "ToolTip" => Value::Struct(vec![
                Value::text(""),
                none(),
                Value::text("Strata"),
                Value::text(now.lines().join("\n")),
            ]),
            // A click opens the menu, where the figures are.
            "ItemIsMenu" => Value::Bool(true),
            "Menu" => Value::Path(MENU_PATH.into()),
            _ => return None,
        })
    }

    fn items(&self) -> Vec<(i32, Vec<(&'static str, Value)>)> {
        let line = || vec![("type", Value::text("separator"))];
        let [cpu, memory, disk] = self.watch.now.lines();
        // Greyed out, they read as figures and not as buttons.
        let figure = |text: String| vec![("label", Value::text(text)), ("enabled", Value::Bool(false))];
        vec![
            (OPEN, vec![("label", Value::text("Open Strata"))]),
            (2, line()),
            (3, figure(cpu)),
            (4, figure(memory)),
            (5, figure(disk)),
            (6, line()),
            (QUIT, vec![("label", Value::text("Remove this icon"))]),
        ]
    }

    fn layout(&self, parent: i32) -> Value {
        let node = |id: i32, properties: Vec<(&'static str, Value)>, children: Vec<Value>| {
            Value::Struct(vec![
                Value::I32(id),
                Value::table(properties),
                Value::Array("v".into(), children),
            ])
        };
        if parent != 0 {
            let item = self.items().into_iter().find(|(id, _)| *id == parent);
            return node(parent, item.map(|(_, properties)| properties).unwrap_or_default(), vec![]);
        }
        let children =
            self.items().into_iter().map(|(id, properties)| node(id, properties, vec![]).variant()).collect();
        node(0, vec![("children-display", Value::text("submenu"))], children)
    }
}

const ITEM_PROPERTIES: [&str; 11] = [
    "Category", "Id", "Title", "Status", "WindowId", "IconName", "IconPixmap", "OverlayIconName", "ToolTip",
    "ItemIsMenu", "Menu",
];
const MENU_PROPERTIES: [&str; 4] = ["Version", "TextDirection", "Status", "IconThemePath"];

/// Some panels ask what there is before they ask for it.
fn describe(path: &str) -> String {
    let body = match path {
        ITEM_PATH => {
            r#"<interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/>
<property name="WindowId" type="i" access="read"/><property name="IconName" type="s" access="read"/>
<property name="IconPixmap" type="a(iiay)" access="read"/>
<property name="OverlayIconName" type="s" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/><property name="Menu" type="o" access="read"/>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
<signal name="NewIcon"/><signal name="NewToolTip"/><signal name="NewTitle"/>
<signal name="NewStatus"><arg type="s"/></signal></interface>"#
        }
        MENU_PATH => {
            r#"<interface name="com.canonical.dbusmenu">
<property name="Version" type="u" access="read"/><property name="TextDirection" type="s" access="read"/>
<property name="Status" type="s" access="read"/><property name="IconThemePath" type="as" access="read"/>
<method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="as" direction="in"/><arg type="u" direction="out"/><arg type="(ia{sv}av)" direction="out"/></method>
<method name="GetGroupProperties"><arg type="ai" direction="in"/><arg type="as" direction="in"/><arg type="a(ia{sv})" direction="out"/></method>
<method name="GetProperty"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
<method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/><arg type="u" direction="in"/></method>
<method name="EventGroup"><arg type="a(isvu)" direction="in"/><arg type="ai" direction="out"/></method>
<method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
<method name="AboutToShowGroup"><arg type="ai" direction="in"/><arg type="ai" direction="out"/><arg type="ai" direction="out"/></method>
<signal name="ItemsPropertiesUpdated"><arg type="a(ia{sv})"/><arg type="a(ias)"/></signal>
<signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal></interface>"#
        }
        "/" => r#"<node name="StatusNotifierItem"/><node name="MenuBar"/>"#,
        _ => "",
    };
    format!(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \
         \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>{body}</node>"
    )
}
