//! Read-only hardware facts used to choose a local model.

/// Physical memory reported by the operating system, in bytes. Returns zero
/// when the platform cannot report it, which callers treat as unknown.
pub fn total_memory_bytes() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.total_memory()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_physical_memory_when_the_platform_supports_it() {
        if sysinfo::IS_SUPPORTED_SYSTEM {
            assert!(total_memory_bytes() > 0);
        }
    }
}
