fn main() {
    #[cfg(windows)]
    {
        if std::path::Path::new("assets/spotik.ico").exists() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/spotik.ico");
            res.set("ProductName", "Spotik");
            res.set("FileDescription", "Spotik — клиент Spotify для Windows 11");
            res.compile().expect("Failed to embed Windows icon resource");
        }
    }
}
