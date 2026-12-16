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
}

/// The built-in catalogue. All files are Qwen3.5 GGUF chat models with
/// tool-calling support in their chat template.
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "qwen3.5-2b-q4_k_m",
        name: "Qwen3.5 2B · Q4_K_M",
        description: "Recommended balance of quality and download size.",
        size_bytes: 1_280_835_840,
        sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
        url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/f6d5376be1edb4d416d56da11e5397a961aca8ae/Qwen3.5-2B-Q4_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-2b-q5_k_m",
        name: "Qwen3.5 2B · Q5_K_M",
        description: "Higher quality than Q4_K_M with a larger download.",
        size_bytes: 1_435_238_656,
        sha256: "1885b3a9195f8cc09da9a7a7a75afdc1e8d5cbf9fc4a499c3961dddea37098ac",
        url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/f6d5376be1edb4d416d56da11e5397a961aca8ae/Qwen3.5-2B-Q5_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-4b-q4_k_m",
        name: "Qwen3.5 4B · Q4_K_M",
        description: "Better reasoning, but slower and needs more memory.",
        size_bytes: 2_740_937_888,
        sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
        url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q4_K_M.gguf?download=true",
    },
    ModelSpec {
        id: "qwen3.5-9b-q4_k_m",
        name: "Qwen3.5 9B · Q4_K_M",
        description: "Best reasoning, but the slowest option and needs the most memory.",
        size_bytes: 5_680_522_464,
        sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
        url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-Q4_K_M.gguf?download=true",
    },
];

/// Looks up a built-in model by its persisted identifier.
pub fn model(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|spec| spec.id == id)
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
        }
    }

    #[test]
    fn lookup_by_id() {
        assert_eq!(
            model("qwen3.5-2b-q4_k_m").unwrap().size_bytes,
            1_280_835_840
        );
        assert!(model("qwen3.5-0.8b-q4_k_m").is_none());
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
}
