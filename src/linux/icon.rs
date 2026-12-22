const NAME: &str = "io.localview.App";

pub struct Icon(std::path::PathBuf);

impl Icon {
    pub fn install() -> crate::Result<Self> {
        let root = std::env::temp_dir().join(format!("local-view-icons-{}", std::process::id()));
        let dir = root.join("hicolor/512x512/apps");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join(format!("{NAME}.png")),
            include_bytes!("../../assets/icons/linux.png"),
        )?;
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::IconTheme::for_display(&display).add_search_path(&root);
        }
        gtk::Window::set_default_icon_name(NAME);
        Ok(Self(root))
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
