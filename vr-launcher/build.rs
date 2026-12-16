fn main() {
    slint_build::compile("ui/main.slint").expect("Slint UI compilation failed");
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "LARP-VR Launcher");
        res.set("FileDescription", "LARP-VR PCVR Launcher & Auto-Updater");
        res.compile().expect("Windows resource compilation failed");
    }
}
