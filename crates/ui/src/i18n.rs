/// Best-effort system locale, reduced to the two locales the MVP ships.
pub fn locale_code() -> &'static str {
    let code = sys_locale::get_locale().unwrap_or_else(|| "en".to_string());
    if code.to_ascii_lowercase().starts_with("ru") {
        "ru"
    } else {
        "en"
    }
}
