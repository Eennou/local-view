use crate::Result;
use futures_channel::oneshot;
use gtk::{gio::{self, prelude::*}, glib::{variant::{Handle, ObjectPath}, Variant, VariantDict}};
use std::{cell::Cell, os::fd::{FromRawFd, OwnedFd}};

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";

pub struct Session(gio::DBusConnection, ObjectPath);

impl Drop for Session {
    fn drop(&mut self) {
        self.0.call(Some(BUS), &self.1, "org.freedesktop.portal.Session", "Close",
            None, None, gio::DBusCallFlags::NONE, -1, gio::Cancellable::NONE, |_| {});
    }
}

fn token() -> String {
    format!("lv{:016x}", std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), ()))
}

async fn request(bus: &gio::DBusConnection, method: &str, session: Option<&ObjectPath>,
                 options: VariantDict) -> Result<VariantDict> {
    // Subscribe before calling the portal: the Response can precede the method reply.
    let sender = bus.unique_name().ok_or("Session bus disconnected")?;
    let sender = sender.trim_start_matches(':').replace('.', "_");
    let id = token();
    let path = format!("{PATH}/request/{sender}/{id}");
    options.insert("handle_token", id);
    let args = match session {
        None => (options,).to_variant(),
        Some(s) if method == "Start" => (s, "", options).to_variant(),
        Some(s) => (s, options).to_variant(),
    };
    let (tx, rx) = oneshot::channel();
    let tx = Cell::new(Some(tx));
    let sub = bus.signal_subscribe(Some(BUS), Some("org.freedesktop.portal.Request"),
        Some("Response"), Some(&path), None, gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, value| {
            if let Some(tx) = tx.take() {
                let _ = tx.send(value.clone());
            }
        });
    let response = async {
        let reply = bus.call_future(Some(BUS), PATH, CAST, method, Some(&args), None,
            gio::DBusCallFlags::NONE, -1).await?;
        if reply.get::<(ObjectPath,)>().as_ref().map(|p| p.0.as_str()) != Some(path.as_str()) {
            return Err("Unexpected desktop portal request path".into());
        }
        match rx.await?.get::<(u32, VariantDict)>() {
            Some((0, data)) => Ok(data),
            Some((1, _)) => Err("Screen sharing cancelled".into()),
            _ => Err(format!("Desktop portal: {method} failed").into()),
        }
    }.await;
    bus.signal_unsubscribe(sub);
    response
}

pub async fn open(extend: bool) -> Result<(Session, u32, OwnedFd)> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    let kind = if extend { 4u32 } else { 1u32 }; // virtual or monitor
    if extend {
        let reply = bus.call_future(Some(BUS), PATH, "org.freedesktop.DBus.Properties",
            "Get", Some(&(CAST, "AvailableSourceTypes").to_variant()), None,
            gio::DBusCallFlags::NONE, -1).await?;
        let types = reply.get::<(Variant,)>().and_then(|v| v.0.get::<u32>()).unwrap_or(0);
        if types & kind == 0 {
            return Err("This desktop portal does not support virtual displays".into());
        }
    }
    let opts = VariantDict::default();
    opts.insert("session_handle_token", token());
    let reply = request(&bus, "CreateSession", None, opts).await?;
    let handle = reply.lookup_value("session_handle", None).ok_or("Missing portal session")?;
    let path = ObjectPath::try_from(handle.str().ok_or("Invalid portal session")?)?;
    let session = Session(bus, path);
    let opts = VariantDict::default();
    opts.insert("types", kind);
    opts.insert("cursor_mode", 2u32); // embedded
    request(&session.0, "SelectSources", Some(&session.1), opts).await?;
    let reply = request(&session.0, "Start", Some(&session.1), VariantDict::default()).await?;
    let (node, props) = reply.lookup::<Vec<(u32, VariantDict)>>("streams")?
        .and_then(|streams| streams.into_iter().next()).ok_or("No monitor selected")?;
    if extend && props.lookup::<u32>("source_type")?.is_some_and(|ty| ty != kind) {
        return Err("The portal did not create a virtual display".into());
    }
    let args = (&session.1, VariantDict::default()).to_variant();
    let (reply, fds) = session.0.call_with_unix_fd_list_future(Some(BUS), PATH, CAST,
        "OpenPipeWireRemote", Some(&args), None, gio::DBusCallFlags::NONE, -1,
        None::<&gio::UnixFDList>).await?;
    let (Handle(index),) = reply.get().ok_or("Missing PipeWire handle")?;
    let fd = fds.ok_or("Missing PipeWire descriptors")?.get(index)?;
    // g_unix_fd_list_get returns a duplicate owned by the caller.
    Ok((session, node, unsafe { OwnedFd::from_raw_fd(fd) }))
}
