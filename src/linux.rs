use super::*;
#[path = "linux/error.rs"]
mod error;
#[path = "linux/icon.rs"]
mod icon;
#[path = "portal.rs"]
mod portal;
use gtk::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    os::fd::IntoRawFd,
    rc::Rc,
};
mod pw {
    use super::*;
    extern "C" {
        fn lv_init();
        fn lv_new(fd: i32, node: u32, mode: i32, user: *mut c_void, w: u32, h: u32) -> *mut c_void;
        fn lv_resize(source: *mut c_void, w: u32, h: u32) -> i32;
        fn lv_poll(source: *mut c_void) -> i32;
        fn lv_free(source: *mut c_void);
    }
    // All callbacks run synchronously inside lv_poll. The boxed state remains
    // valid until the stream is destroyed, even when Source itself moves.
    pub struct Source<T> {
        ptr: *mut c_void,
        pub data: Box<T>,
    }
    impl<T> Source<T> {
        pub fn new(fd: i32, node: u32, mode: i32, data: T, (w, h): (u32, u32)) -> Result<Self> {
            static INIT: std::sync::Once = std::sync::Once::new();
            INIT.call_once(|| unsafe { lv_init() });
            let mut data = Box::new(data);
            let ptr = unsafe { lv_new(fd, node, mode, (&mut *data as *mut T).cast(), w, h) };
            if ptr.is_null() {
                return Err("Failed to connect to PipeWire".into());
            }
            Ok(Self { ptr, data })
        }
        pub fn poll(&mut self) -> Result<()> {
            match unsafe { lv_poll(self.ptr) } {
                -2 => Err("Virtual display resolution is outside the supported range".into()),
                n if n < 0 => Err("PipeWire stream disconnected".into()),
                _ => Ok(()),
            }
        }
    }
    impl Source<Frame> {
        pub fn resize(&mut self, (w, h): (u32, u32)) -> Result<()> {
            if unsafe { lv_resize(self.ptr, w, h) } < 0 {
                return Err("PipeWire could not update the virtual display mode".into());
            }
            Ok(())
        }
    }
    impl<T> Drop for Source<T> {
        fn drop(&mut self) {
            unsafe { lv_free(self.ptr) }
        }
    }
    #[no_mangle]
    unsafe extern "C" fn lv_pixels(
        user: *mut Frame,
        ptr: *const u8,
        w: u32,
        h: u32,
        stride: u32,
        rgb: i32,
        virtual_display: i32,
    ) -> i32 {
        let (long, short) = config::MAX_VIRTUAL_DISPLAY;
        if virtual_display != 0 && (w.max(h) > long || w.min(h) > short || w < 2 || h < 2) {
            return -1;
        }
        let f = &mut *user;
        f.width = w;
        f.height = h;
        f.bgra.clear();
        for y in 0..h {
            f.bgra.extend_from_slice(std::slice::from_raw_parts(
                ptr.add(y as usize * stride as usize),
                w as usize * 4,
            ));
        }
        if rgb != 0 {
            for pixel in f.bgra.chunks_exact_mut(4) {
                pixel.swap(0, 2)
            }
        }
        0
    }
    #[no_mangle]
    unsafe extern "C" fn lv_audio(user: *mut Samples, ptr: *mut f32, len: usize, play: i32) {
        let mut q = (*user).lock().unwrap_or_else(|e| e.into_inner());
        if play == 1 {
            for i in 0..len {
                ptr.add(i).write(q.pop_front().unwrap_or_default());
            }
        } else {
            q.extend(std::slice::from_raw_parts(ptr, len));
            while q.len() > config::AUDIO_QUEUE {
                q.pop_front();
            }
        }
    }
}
pub fn play(q: Samples) -> Result<Worker> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = thread::spawn(move || {
        let mut sound = pw::Source::new(-1, 0, 2, q, (0, 0)).map_err(|e| e.to_string())?;
        while !flag.load(Ordering::Acquire) {
            sound.poll().map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(3));
        }
        Ok(())
    });
    Ok(Worker {
        updates: None,
        stop,
        worker: Some(worker),
    })
}
struct Stream {
    worker: Worker,
    session: Option<portal::Session>,
    viewer: Option<(gtk::Window, gtk::Picture, receive::Picture)>,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.session.take();
        if let Some((win, _, _)) = &self.viewer {
            win.close();
        }
    }
}
impl Stream {
    fn poll(&mut self) -> Option<String> {
        if let Some((win, pic, frames)) = &self.viewer {
            if !win.is_visible() {
                return Some("Stopped".into());
            }
            let scale = pic.scale_factor();
            let update = frames
                .lock()
                .unwrap()
                .poll(pic.width() * scale, pic.height() * scale);
            match update {
                receive::Update::Unchanged => {}
                receive::Update::Waiting => pic.set_paintable(None::<&gtk::gdk::MemoryTexture>),
                receive::Update::Video(f) => {
                    let tex = gtk::gdk::MemoryTexture::new(
                        f.width as i32,
                        f.height as i32,
                        gtk::gdk::MemoryFormat::B8g8r8a8,
                        &glib::Bytes::from_owned(f.bgra),
                        f.width as usize * 4,
                    );
                    pic.set_paintable(Some(&tex));
                }
            }
        }
        self.worker.ended()
    }
}
fn toggle_fullscreen(win: &gtk::Window) {
    if win.is_fullscreen() {
        win.unfullscreen();
    } else {
        win.fullscreen();
    }
}

fn viewer_window(pic: &gtk::Picture, code: &str) -> gtk::Window {
    let stage = gtk::Overlay::new();
    stage.add_css_class("lv-video");
    stage.set_child(Some(pic));
    let waiting = gtk::Box::new(gtk::Orientation::Vertical, 6);
    waiting.set_valign(gtk::Align::Center);
    waiting.set_halign(gtk::Align::Center);
    waiting.set_can_target(false);
    waiting.append(&gtk::Label::new(Some(receive::WAITING)));
    let name = gtk::Label::new(Some(discovery::receiver_name()));
    name.add_css_class("lv-host");
    waiting.append(&name);
    waiting.append(&gtk::Label::new(Some(code)));
    stage.add_overlay(&waiting);
    pic.connect_paintable_notify(move |p| waiting.set_visible(p.paintable().is_none()));
    let win = gtk::Window::builder()
        .title("Local View • Receive")
        .default_width(960)
        .default_height(540)
        .child(&stage)
        .build();
    let header = gtk::HeaderBar::new();
    let expand = gtk::Button::builder()
        .icon_name("view-fullscreen-symbolic")
        .tooltip_text("Fullscreen (F11)")
        .build();
    header.pack_end(&expand);
    win.set_titlebar(Some(&header));
    let weak = win.downgrade();
    expand.connect_clicked(move |_| {
        if let Some(win) = weak.upgrade() {
            toggle_fullscreen(&win);
        }
    });
    win.connect_fullscreened_notify(move |win| {
        if win.is_fullscreen() {
            expand.set_icon_name("view-restore-symbolic");
            expand.set_tooltip_text(Some("Exit fullscreen (Esc)"));
        } else {
            expand.set_icon_name("view-fullscreen-symbolic");
            expand.set_tooltip_text(Some("Fullscreen (F11)"));
        }
    });
    let keys = gtk::EventControllerKey::new();
    let weak = win.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(win) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        match key {
            gtk::gdk::Key::F11 => toggle_fullscreen(&win),
            gtk::gdk::Key::Escape if win.is_fullscreen() => win.unfullscreen(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    win.add_controller(keys);
    let click = gtk::GestureClick::new();
    click.set_button(1);
    let weak = win.downgrade();
    click.connect_pressed(move |_, count, _, _| {
        if count == 2 {
            if let Some(win) = weak.upgrade() {
                toggle_fullscreen(&win);
            }
        }
    });
    pic.add_controller(click);
    win
}
fn virtual_size((w, h): (u32, u32)) -> (u32, u32) {
    let (long, short) = config::MAX_VIRTUAL_DISPLAY;
    let (max_w, max_h) = if w >= h { (long, short) } else { (short, long) };
    let scale = (max_w as f64 / w as f64)
        .min(max_h as f64 / h as f64)
        .min(1.0);
    let side = |n| ((n as f64 * scale).round() as u32).max(320) & !1;
    (side(w), side(h))
}

async fn start(addr: Option<Target>, audio: bool, virtual_display: bool) -> Result<Stream> {
    let Some(addr) = addr else {
        let frames = receive::Picture::default();
        let (worker, code) = receive::listen(frames.clone())?;
        let pic = gtk::Picture::new();
        let win = viewer_window(&pic, &code);
        if let Some(app) = gtk::gio::Application::default().and_downcast::<gtk::Application>() {
            win.set_application(Some(&app));
        }
        win.present();
        return Ok(Stream {
            worker,
            session: None,
            viewer: Some((win, pic, frames)),
        });
    };
    let (session, node, remote) = portal::open(virtual_display).await?;
    let worker = Worker::start(addr, audio, move |samples| {
        let mut remote = Some(remote);
        let mut video: Option<pw::Source<Frame>> = None;
        let mut requested = (0, 0);
        let mut sound = samples
            .map(|q| pw::Source::new(-1, 0, 1, q, (0, 0)))
            .transpose()?;
        Ok(Box::new(move |frame, viewport, _| {
            if let Some(s) = &mut sound {
                s.poll()?;
            }
            // Wait for the first receiver reply before negotiating a new output.
            let size = if virtual_display {
                let Some(bounds) = viewport else {
                    return Ok(());
                };
                virtual_size(bounds)
            } else {
                (0, 0)
            };
            if let Some(fd) = remote.take() {
                video = Some(pw::Source::new(
                    fd.into_raw_fd(),
                    node,
                    0,
                    Frame::default(),
                    size,
                )?);
                requested = size;
            }
            let video = video.as_mut().unwrap();
            if size != requested {
                video.resize(size)?;
                requested = size;
            }
            video.poll()?;
            if video.data.width != 0 {
                std::mem::swap(frame, &mut video.data);
                video.data.width = 0;
            }
            Ok(())
        }))
    });
    Ok(Stream {
        worker,
        session: Some(session),
        viewer: None,
    })
}

// Adwaita registers GTK types and callbacks that can outlive the last window.
fn init_adwaita() -> bool {
    use libloading::Library;
    static LIB: std::sync::OnceLock<Option<Library>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        // The major-version SONAME fixes the ABI of void adw_init(void).
        let library = Library::new("libadwaita-1.so.0").ok()?;
        let init = library.get::<unsafe extern "C" fn()>(b"adw_init\0").ok()?;
        init();
        Some(library)
    })
    .is_some()
}

fn address_menu(address: Rc<Cell<Option<Ipv4Addr>>>) -> gtk::MenuButton {
    let entry = gtk::Entry::builder()
        .placeholder_text("192.168.1.10")
        .build();
    let error = gtk::Label::new(None);
    error.add_css_class("error");
    let add = gtk::Button::with_label("Add");
    add.add_css_class("suggested-action");
    let cancel = gtk::Button::with_label("Cancel");
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_homogeneous(true);
    actions.append(&add);
    actions.append(&cancel);
    let form = gtk::Box::new(gtk::Orientation::Vertical, 10);
    form.set_width_request(260);
    form.append(&gtk::Label::new(Some("Receiver IPv4")));
    form.append(&entry);
    form.append(&error);
    form.append(&actions);
    let popup = gtk::Popover::builder().child(&form).build();
    let saved = address.clone();
    let field = entry.clone();
    let message = error.clone();
    popup.connect_show(move |_| {
        message.set_visible(false);
        field.set_text(&saved.get().map(|ip| ip.to_string()).unwrap_or_default());
        field.grab_focus();
        field.select_region(0, -1);
    });
    let weak = popup.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(popup) = weak.upgrade() {
            popup.popdown();
        }
    });
    let weak = popup.downgrade();
    entry.connect_activate(move |field| match discovery::manual_ip(&field.text()) {
        Ok(ip) => {
            address.set(ip);
            if let Some(popup) = weak.upgrade() {
                popup.popdown();
            }
        }
        Err(msg) => {
            error.set_text(msg);
            error.set_visible(true);
        }
    });
    add.connect_clicked(move |_| entry.emit_activate());
    let button = gtk::MenuButton::builder()
        .label("+ Add by IP")
        .popover(&popup)
        .build();
    button.add_css_class("flat");
    button
}

fn selected_target(list: &gtk::ListBox, devices: &discovery::Devices) -> Option<Target> {
    let index = list.selected_row()?.index();
    devices.get(index as usize).and_then(|d| d.target)
}

fn show_devices(
    list: &gtk::ListBox,
    previous: &mut discovery::Devices,
    devices: discovery::Devices,
) {
    let selected = selected_target(list, previous);
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
    for device in &devices {
        let label = gtk::Label::builder()
            .label(device.caption.as_str())
            .xalign(0.)
            .margin_start(12)
            .margin_end(12)
            .height_request(38)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .build();
        let row = gtk::ListBoxRow::builder()
            .child(&label)
            .selectable(device.target.is_some())
            .activatable(device.target.is_some())
            .build();
        list.append(&row);
        if selected.is_some() && device.target == selected {
            list.select_row(Some(&row));
        }
    }
    *previous = devices;
}
pub fn run() -> Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--install")) {
        return icon::install();
    }
    glib::set_application_name("Local View");
    glib::set_prgname(Some("local-view"));
    gtk::init()?;
    gtk::Window::set_default_icon_name(icon::ID);
    init_adwaita();
    let css = gtk::CssProvider::new();
    css.load_from_data(
        "
        .lv-video { background-color: black; color: #aaa; font-size: 16px; }
        .lv-video .lv-host { color: #ddd; font-weight: bold; font-size: 18px; }
        .lv-share > button { border-top-right-radius: 0; border-bottom-right-radius: 0; }
        .lv-share > menubutton, .lv-share > menubutton > button {
            border-top-left-radius: 0; border-bottom-left-radius: 0; margin-left: 0;
        }
        .lv-share > menubutton > button { border-left: 1px solid alpha(currentColor,0.28); }
        button.lv-stop { background: #c01c28; color: white; }
        button.lv-stop:hover { background: #e01b24; }
        button.lv-stop:active { background: #a51d2d; }
    ",
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let app = gtk::Application::builder().application_id(icon::ID).build();
    // Only the primary instance receives startup. Keep its temporary files
    // alive until the main loop exits, even when another launch activates it.
    let registration = Rc::new(RefCell::new(None));
    let guard = registration.clone();
    app.connect_startup(move |_| match icon::register() {
        Ok(files) => *guard.borrow_mut() = files,
        Err(e) => eprintln!("Cannot register Local View with the desktop: {e}"),
    });
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        video::warm_up();
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Local View")
            .default_width(434)
            .default_height(472)
            .build();
        let header = gtk::HeaderBar::new();
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some("Local View"));
        title.add_css_class("title");
        let status = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(36)
            .build();
        status.add_css_class("subtitle");
        status.add_css_class("dim-label");
        titles.append(&title);
        let subtitle = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(180)
            .child(&status)
            .build();
        titles.append(&subtitle);
        header.set_title_widget(Some(&titles));
        window.set_titlebar(Some(&header));
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 16);
        for set in [
            gtk::Box::set_margin_top,
            gtk::Box::set_margin_bottom,
            gtk::Box::set_margin_start,
            gtk::Box::set_margin_end,
        ] {
            set(&panel, 24)
        }
        let modes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        modes.set_homogeneous(true);
        modes.add_css_class("linked");
        let send = gtk::ToggleButton::with_label("Send");
        let receive = gtk::ToggleButton::with_label("Receive");
        receive.set_group(Some(&send));
        send.set_active(true);
        modes.append(&send);
        modes.append(&receive);
        panel.append(&modes);
        let devices = Rc::new(RefCell::new(discovery::Devices::new()));
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        let empty = gtk::Label::new(Some("Searching for receivers…"));
        empty.add_css_class("dim-label");
        list.set_placeholder(Some(&empty));
        let picker_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let heading = gtk::Label::builder().label("Receivers").xalign(0.).build();
        heading.add_css_class("heading");
        let address = Rc::new(Cell::new(None));
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        heading.set_hexpand(true);
        header.append(&heading);
        header.append(&address_menu(address.clone()));
        picker_box.append(&header);
        let scroll = gtk::ScrolledWindow::builder()
            .min_content_height(120)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .has_frame(true)
            .child(&list)
            .build();
        picker_box.append(&scroll);
        panel.append(&picker_box);
        let hint = gtk::Label::builder()
            .label(discovery::hint(false))
            .wrap(true)
            .xalign(0.)
            .max_width_chars(40)
            .build();
        hint.add_css_class("dim-label");
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 16);
        footer.set_valign(gtk::Align::End);
        panel.append(&footer);
        footer.append(&hint);
        let virtual_display = gtk::CheckButton::with_label("Virtual Display");
        footer.append(&virtual_display);
        let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        split.add_css_class("linked");
        split.add_css_class("lv-share");
        let share = gtk::Button::with_label("Share Screen");
        share.set_hexpand(true);
        share.add_css_class("suggested-action");
        let with_audio = gtk::Button::with_label("Share Screen with audio");
        with_audio.add_css_class("flat");
        let popover = gtk::Popover::builder()
            .halign(gtk::Align::End)
            .child(&with_audio)
            .build();
        let menu = gtk::MenuButton::builder()
            .icon_name("pan-down-symbolic")
            .popover(&popover)
            .tooltip_text("Sharing options")
            .build();
        menu.add_css_class("suggested-action");
        split.append(&share);
        split.append(&menu);
        footer.append(&split);
        let button = gtk::Button::with_label("Start Receiving");
        footer.append(&button);
        let controls = split.downgrade();
        list.connect_row_selected(move |_, row| {
            if let Some(b) = controls.upgrade() {
                b.set_sensitive(row.is_some());
            }
        });
        window.set_child(Some(&panel));
        let state = Rc::new(RefCell::new(None::<Stream>));
        let rx = receive.downgrade();
        let update = {
            let send = send.downgrade();
            let receive = receive.downgrade();
            let picker_box = picker_box.clone();
            let list = list.clone();
            let split = split.downgrade();
            let virtual_display = virtual_display.clone();
            let button = button.downgrade();
            move |active: bool, msg: &str| {
                let Some(mode) = receive.upgrade() else {
                    return;
                };
                mode.set_sensitive(!active);
                if let Some(b) = send.upgrade() {
                    b.set_sensitive(!active);
                }
                picker_box.set_visible(!mode.is_active());
                footer.set_vexpand(mode.is_active());
                picker_box.set_sensitive(!active);
                hint.set_text(discovery::hint(mode.is_active()));
                virtual_display.set_visible(!mode.is_active());
                virtual_display.set_sensitive(!active);
                if let Some(b) = split.upgrade() {
                    b.set_visible(!active && !mode.is_active());
                    b.set_sensitive(!active && list.selected_row().is_some());
                }
                if let Some(b) = button.upgrade() {
                    b.set_visible(active || mode.is_active());
                    b.set_sensitive(true);
                    b.set_label(if active { "Stop" } else { "Start Receiving" });
                    if active {
                        b.add_css_class("lv-stop");
                    } else {
                        b.remove_css_class("lv-stop");
                    }
                }
                // Keep the text in place while the revealer closes.
                if !msg.is_empty() {
                    status.set_text(msg);
                    status.set_tooltip_text(Some(msg));
                }
                subtitle.set_reveal_child(!msg.is_empty());
            }
        };
        update(false, "");
        let changed = update.clone();
        receive.connect_toggled(move |_| changed(false, ""));
        let mut browser = discovery::Browser::new().ok();
        let picker = list.downgrade();
        let idle = picker_box.downgrade();
        let peers = devices.clone();
        glib::timeout_add_local(config::UI_REFRESH, move || {
            let Some(list) = picker.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if idle
                .upgrade()
                .is_some_and(|p| p.is_visible() && p.is_sensitive())
            {
                if let Some(browser) = &mut browser {
                    if let Some(found) = browser.poll(address.get()) {
                        show_devices(&list, &mut peers.borrow_mut(), found);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        let refresh = update.clone();
        let current = state.clone();
        let weak = window.downgrade();
        let action = button.downgrade();
        let perform = move |include_audio: bool| {
            let Some(b) = action.upgrade() else { return };
            if current.borrow_mut().take().is_some() {
                video::warm_up();
                refresh(false, "Stopped");
                return;
            }
            let receiving = rx.upgrade().is_some_and(|b| b.is_active());
            let extend = !receiving && virtual_display.is_active();
            let url = if receiving {
                None
            } else {
                let Some(receiver) = selected_target(&list, &devices.borrow()) else {
                    return;
                };
                Some(match destination(receiver) {
                    Ok(url) => url,
                    Err(e) => {
                        refresh(false, &e.to_string());
                        if let Some(window) = weak.upgrade() {
                            error::show(&window, &e.to_string());
                        }
                        return;
                    }
                })
            };
            refresh(
                true,
                if receiving {
                    "Starting receiver"
                } else if extend {
                    "Creating virtual display…"
                } else {
                    "Select a monitor"
                },
            );
            b.set_sensitive(false);
            let refresh = refresh.clone();
            let current = current.clone();
            let weak = weak.clone();
            glib::spawn_future_local(async move {
                let result = start(url, include_audio, extend).await;
                let Some(window) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(stream) => {
                        *current.borrow_mut() = Some(stream);
                        refresh(
                            true,
                            if receiving {
                                LISTENING.as_str()
                            } else {
                                "Connecting…"
                            },
                        )
                    }
                    Err(e) => {
                        let message = e.to_string();
                        refresh(false, &message);
                        error::show(&window, &message);
                    }
                }
            });
        };
        let plain = perform.clone();
        share.connect_clicked(move |_| plain(false));
        let audio = perform.clone();
        let popup = popover.downgrade();
        with_audio.connect_clicked(move |_| {
            if let Some(p) = popup.upgrade() {
                p.popdown();
            }
            audio(true);
        });
        button.connect_clicked(move |_| perform(false));
        let current = state.clone();
        window.connect_close_request(move |_| {
            current.borrow_mut().take();
            glib::Propagation::Proceed
        });
        let weak = window.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
            let Some(window) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if let Some(msg) = state.borrow().as_ref().and_then(|s| s.worker.status()) {
                update(true, msg);
            }
            let end = state.borrow_mut().as_mut().and_then(|s| s.poll());
            if let Some(msg) = end {
                state.borrow_mut().take();
                video::warm_up();
                update(false, &msg);
                if msg != "Stopped" {
                    error::show(&window, &msg);
                }
            }
            glib::ControlFlow::Continue
        });
        window.present();
    });
    let exit = app.run();
    registration.borrow_mut().take();
    if exit != glib::ExitCode::SUCCESS {
        return Err("GTK startup failed".into());
    }
    Ok(())
}
