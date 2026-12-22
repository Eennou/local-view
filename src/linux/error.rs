use gtk::prelude::*;

pub fn show(parent: &gtk::ApplicationWindow, message: &str) {
    let dialog = gtk::Dialog::builder()
        .title("Local View — Error")
        .transient_for(parent)
        .modal(true)
        .default_width(620)
        .default_height(260)
        .build();
    dialog.add_button("Copy", gtk::ResponseType::Other(1));
    dialog.add_button("Close", gtk::ResponseType::Close);
    let text = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(12)
        .right_margin(12)
        .top_margin(12)
        .bottom_margin(12)
        .build();
    text.buffer().set_text(message);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&text)
        .build();
    dialog.content_area().append(&scroll);
    let message = message.to_owned();
    dialog.connect_response(move |dialog, response| {
        if response == gtk::ResponseType::Other(1) {
            dialog.clipboard().set_text(&message);
        } else {
            dialog.close();
        }
    });
    dialog.present();
}
