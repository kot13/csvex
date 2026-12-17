//! Curated, downloadable local models.
//!
//! Every URL is pinned to an immutable Hugging Face revision and carries the
//! expected byte size and SHA-256 of that exact file. No model binary is
//! distributed with the app.

/// A model that CSV Explorer knows how to download and run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    /// Stable identifier persisted in `settings.json`.
    pub id: &'static str,
    /// Short display name.
    pub name: &'static str,
    /// One-line description shown in Settings.
    pub description: &'static str,
    /// Download size in bytes.
    pub size_bytes: u64,
    /// Memory the model needs with the default 16K context, with headroom for
    /// the rest of the app. Values use decimal gigabytes, like the download
    /// sizes shown next to them in Settings.
    pub memory_bytes: u64,
    /// Expected SHA-256 of the downloaded GGUF file.
    pub sha256: &'static str,
    /// Pinned download URL.
    pub url: &'static str,
}

impl ModelSpec {
    /// Suggested file name for diagnostics and downloads.
    pub fn file_name(&self) -> String {
        format!("{}.gguf", self.id)
    }

    /// Whether this Mac or PC has enough memory to leave room for the model
    /// and the rest of the system. See [`fits_memory`].
    pub fn fits_memory(&self, physical_memory_bytes: u64) -> bool {
        fits_memory(self.memory_bytes, physical_memory_bytes)
    }
}

/// The built-in catalogue. All files are Qwen3.5 GGUF chat models with
/// tool-calling support in their chat template, strongest first.
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "qwen3.5-35b-a3b-q4_k_m",
        name: "Qwen3.5 35B-A3B · Q4_K_M",
        description: "The largest model. It uses a mixture of experts, so it answers about as quickly as the 9B.",
        size_bytes: 22_016_023_168,
        memory_bytes: 24_000_000_000,
        sha256: "3b46d1066bc91cc2d613e3bc22ce691dd77e6f0d33c9060690d24ce6de494375",
        url: "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/bc014a17be43adabd7066b7a86075ff935c6a4e2/Qwen3.5-35B-A3B-Q4_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-27b-q4_k_m",
        name: "Qwen3.5 27B · Q4_K_M",
        description: "A larger model for a computer with more memory. It is slower than the 9B.",
        size_bytes: 16_740_812_704,
        memory_bytes: 20_500_000_000,
        sha256: "84b5f7f112156d63836a01a69dc3f11a6ba63b10a23b8ca7a7efaf52d5a2d806",
        url: "https://huggingface.co/unsloth/Qwen3.5-27B-GGUF/resolve/3221f178a6b842d04f1fb42f1c413534adcc0a6a/Qwen3.5-27B-Q4_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-9b-q4_k_m",
        name: "Qwen3.5 9B · Q4_K_M",
        description: "The everyday choice: writes careful SQL and answers in a few seconds.",
        size_bytes: 5_680_522_464,
        memory_bytes: 7_500_000_000,
        sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
        url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-Q4_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-4b-q4_k_m",
        name: "Qwen3.5 4B · Q4_K_M",
        description: "Small and quick, but it can make mistakes and gets queries wrong too often to be recommended.",
        size_bytes: 2_740_937_888,
        memory_bytes: 4_800_000_000,
        sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
        url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q4_K_M.gguf?download=true",
    },
];

/// Looks up a built-in model by its persisted identifier.
pub fn model(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|spec| spec.id == id)
}

/// Whether a model with `required_memory_bytes` fits while keeping a quarter
/// of physical memory for the operating system and other apps. Zero means the
/// platform did not report its memory: do not block the user in that case.
pub fn fits_memory(required_memory_bytes: u64, physical_memory_bytes: u64) -> bool {
    physical_memory_bytes == 0 || required_memory_bytes <= physical_memory_bytes / 4 * 3
}

/// The most capable built-in model that fits into physical memory. Used for
/// the single "Recommended for this computer" marker in Settings.
pub fn recommended_model(physical_memory_bytes: u64) -> Option<&'static ModelSpec> {
    if physical_memory_bytes == 0 {
        return None;
    }
    MODELS
        .iter()
        .filter(|spec| spec.fits_memory(physical_memory_bytes))
        .max_by_key(|spec| spec.memory_bytes)
}

/// Conservative memory estimate for an arbitrary GGUF file. llama.cpp maps
/// the file and needs room for its context, KV cache, and scratch buffers.
pub fn custom_model_memory_bytes(file_size_bytes: u64) -> u64 {
    file_size_bytes
        .saturating_add(file_size_bytes / 5)
        .saturating_add(1_000_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_ids_and_hashes_are_unique() {
        let mut ids = std::collections::HashSet::new();
        let mut hashes = std::collections::HashSet::new();
        for spec in MODELS {
            assert!(ids.insert(spec.id), "duplicate model id {}", spec.id);
            assert!(hashes.insert(spec.sha256), "duplicate hash {}", spec.sha256);
            assert!(spec.id.ends_with("_k_m"), "unexpected quantization id");
            assert!(spec.url.contains("/resolve/"), "url must pin a revision");
            assert!(spec.url.ends_with("?download=true"));
            assert!(spec.sha256.len() == 64);
            assert!(spec.memory_bytes > spec.size_bytes);
        }
        assert_eq!(MODELS.len(), 4);
        assert!(MODELS.iter().all(|spec| !spec.name.contains("2B")));
    }

    #[test]
    fn lookup_by_id() {
        assert_eq!(
            model("qwen3.5-4b-q4_k_m").unwrap().size_bytes,
            2_740_937_888
        );
        assert!(model("qwen3.5-2b-q4_k_m").is_none());
        assert!(model("qwen3.5-2b-q5_k_m").is_none());
        assert!(model("missing").is_none());
    }

    #[test]
    fn nine_b_q4_k_m_entry_is_pinned() {
        let spec = model("qwen3.5-9b-q4_k_m").expect("9B Q4_K_M model");
        assert_eq!(spec.name, "Qwen3.5 9B · Q4_K_M");
        assert_eq!(spec.size_bytes, 5_680_522_464);
        assert_eq!(
            spec.sha256,
            "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8"
        );
        assert_eq!(
            spec.url,
            "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-Q4_K_M.gguf?download=true"
        );
    }

    #[test]
    fn larger_qwen_entries_and_memory_requirements_are_pinned() {
        let model_27b = model("qwen3.5-27b-q4_k_m").expect("27B Q4_K_M model");
        assert_eq!(model_27b.name, "Qwen3.5 27B · Q4_K_M");
        assert_eq!(model_27b.size_bytes, 16_740_812_704);
        assert_eq!(model_27b.memory_bytes, 20_500_000_000);
        assert_eq!(
            model_27b.sha256,
            "84b5f7f112156d63836a01a69dc3f11a6ba63b10a23b8ca7a7efaf52d5a2d806"
        );
        assert_eq!(
            model_27b.url,
            "https://huggingface.co/unsloth/Qwen3.5-27B-GGUF/resolve/3221f178a6b842d04f1fb42f1c413534adcc0a6a/Qwen3.5-27B-Q4_K_M.gguf?download=true"
        );

        let model_35b = model("qwen3.5-35b-a3b-q4_k_m").expect("35B-A3B Q4_K_M model");
        assert_eq!(model_35b.name, "Qwen3.5 35B-A3B · Q4_K_M");
        assert_eq!(model_35b.size_bytes, 22_016_023_168);
        assert_eq!(model_35b.memory_bytes, 24_000_000_000);
        assert_eq!(
            model_35b.sha256,
            "3b46d1066bc91cc2d613e3bc22ce691dd77e6f0d33c9060690d24ce6de494375"
        );
        assert_eq!(
            model_35b.url,
            "https://huggingface.co/unsloth/Qwen3.5-35B-A3B-GGUF/resolve/bc014a17be43adabd7066b7a86075ff935c6a4e2/Qwen3.5-35B-A3B-Q4_K_M.gguf?download=true"
        );
    }

    #[test]
    fn memory_fit_keeps_a_quarter_of_physical_memory_free() {
        assert!(fits_memory(7_500_000_000, 16 << 30));
        assert!(!fits_memory(20_500_000_000, 16 << 30));
        assert!(fits_memory(24_000_000_000, 32 << 30));
        assert!(!fits_memory(24_000_000_000, 24 << 30));
        assert!(fits_memory(6_000, 8_000));
        assert!(!fits_memory(6_001, 8_000));
        assert!(fits_memory(24_000_000_000, 0));
    }

    #[test]
    fn recommendation_uses_the_most_capable_fitting_model() {
        let sixteen_gb = 16_u64 << 30;
        assert_eq!(
            recommended_model(sixteen_gb).map(|spec| spec.id),
            Some("qwen3.5-9b-q4_k_m")
        );
        assert_eq!(
            recommended_model(32_u64 << 30).map(|spec| spec.id),
            Some("qwen3.5-35b-a3b-q4_k_m")
        );
        assert_eq!(
            recommended_model(8_u64 << 30).map(|spec| spec.id),
            Some("qwen3.5-4b-q4_k_m")
        );
        assert!(recommended_model(4_u64 << 30).is_none());
        assert!(recommended_model(0).is_none());
    }

    #[test]
    fn custom_model_memory_adds_context_headroom() {
        assert_eq!(custom_model_memory_bytes(10_000_000_000), 13_000_000_000);
        assert_eq!(custom_model_memory_bytes(0), 1_000_000_000);
    }
}
