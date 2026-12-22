//! Pinned downloads: the llama.cpp runtime and the models it can run.

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

/// llama.cpp release b13335, the official Windows x64 CPU build. It picks the
/// best CPU kernels at run time, from SSE4.2 up to AVX-512.
pub const RUNTIME_TAG: &str = "b13335";
pub const RUNTIME_URL: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13335/llama-b13335-bin-win-cpu-x64.zip";
pub const RUNTIME_SHA256: &str = "aca0b3e0b4869932c8ff912c44b581c607361711c81a82dac134d93301b63c49";
pub const RUNTIME_BYTES: u64 = 27_314_733;
/// Folder under the local model root that holds the unpacked runtime.
pub const RUNTIME_DIR: &str = "llama-b13335";

/// Files the server needs from the runtime archive: the server, every archive
/// DLL it loads (see `runtime-imports.txt`) and the CPU backend that runs on any
/// x64 CPU.
#[cfg(windows)]
pub const RUNTIME_FILES: &[&str] = &[
    "llama-server.exe",
    "llama-server-impl.dll",
    "llama-common.dll",
    "mtmd.dll",
    "llama.dll",
    "ggml.dll",
    "ggml-base.dll",
    "libomp.dll",
    "ggml-cpu-x64.dll",
];
#[cfg(not(windows))]
pub const RUNTIME_FILES: &[&str] = &["llama-server"];

/// Faster CPU backends, unpacked with [`RUNTIME_FILES`]; the server loads the
/// best one the CPU supports. Nothing else in the archive is unpacked.
#[cfg(windows)]
pub const RUNTIME_CPU_VARIANTS: &[&str] = &[
    "ggml-cpu-sse42.dll",
    "ggml-cpu-sandybridge.dll",
    "ggml-cpu-ivybridge.dll",
    "ggml-cpu-piledriver.dll",
    "ggml-cpu-haswell.dll",
    "ggml-cpu-skylakex.dll",
    "ggml-cpu-cannonlake.dll",
    "ggml-cpu-cascadelake.dll",
    "ggml-cpu-icelake.dll",
    "ggml-cpu-cooperlake.dll",
    "ggml-cpu-alderlake.dll",
    "ggml-cpu-zen4.dll",
    "ggml-cpu-sapphirerapids.dll",
];
#[cfg(not(windows))]
pub const RUNTIME_CPU_VARIANTS: &[&str] = &[];

/// The server executable inside [`RUNTIME_DIR`].
pub const SERVER_EXE: &str = RUNTIME_FILES[0];

/// A GGUF model file pinned by repository revision, size and SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    pub name: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub license: &'static str,
    /// Free physical memory needed to start: the peak resident memory measured
    /// in use with `--no-repack` and a 4096-token context, plus headroom.
    pub min_available: u64,
    /// The drafter the model runs with. Howl downloads neither file of such a
    /// pair: the user puts both in the models folder.
    pub draft: Option<DraftSpec>,
}

/// A DFlash2 drafter pinned by size and SHA-256. It guesses tokens for the one
/// model it was trained for, which keeps only those it would have picked, and
/// cannot run on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftSpec {
    pub file: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// Best planner in the local model trial (26/38 tasks); peaks at 3.1-3.3 GiB.
pub const QWEN3_5_4B: ModelSpec = ModelSpec {
    name: "Qwen3.5-4B",
    file: "Qwen3.5-4B-Q3_K_M.gguf",
    url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-Q3_K_M.gguf",
    bytes: 2_293_388_448,
    sha256: "d6981ab4d77ba712b48ef69d69042d75b5e39b9dce5fb5a5b054fd08e06afb95",
    license: "Apache-2.0",
    min_available: 3584 * MIB,
    draft: None,
};

/// Half the accuracy of Qwen3.5-4B (14/38) at 2.6 GiB peak.
pub const MINISTRAL_3_3B: ModelSpec = ModelSpec {
    name: "Ministral-3-3B-Instruct-2512",
    file: "Ministral-3-3B-Instruct-2512-Q4_K_M.gguf",
    url: "https://huggingface.co/mistralai/Ministral-3-3B-Instruct-2512-GGUF/resolve/eb599d408350ea2bb60452cb86be7c7b2fc28227/Ministral-3-3B-Instruct-2512-Q4_K_M.gguf",
    bytes: 2_147_023_008,
    sha256: "9ed150d4367e68df0ac8e1540f6ddc65b42d0ee26378329d1ecbca60f93fc5f8",
    license: "Apache-2.0",
    min_available: 2944 * MIB,
    draft: None,
};

/// Fits easily (1.7 GiB peak) but reached the goal on only 6/38 tasks.
pub const QWEN3_5_2B: ModelSpec = ModelSpec {
    name: "Qwen3.5-2B",
    file: "Qwen3.5-2B-Q4_K_M.gguf",
    url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/f6d5376be1edb4d416d56da11e5397a961aca8ae/Qwen3.5-2B-Q4_K_M.gguf",
    bytes: 1_280_835_840,
    sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
    license: "Apache-2.0",
    min_available: 1984 * MIB,
    draft: None,
};

/// Liquid AI's LFM3-1.7B with its DFlash2 drafter, used only when
/// `local-model.json` names it. Peaks at 1.6 GiB with both files loaded.
/// On a 4-core Linux CPU it was slower than LFM3-1.7B without the drafter.
pub const LFM3_1_7B_DFLASH2: ModelSpec = ModelSpec {
    name: "LFM3-1.7B-DFlash2",
    file: "LFM3-1.7B-QAD-Q4_0.gguf",
    url: "https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF/resolve/cd0c74c575b5c416f3011b5b4c298077f26ca8c2/LFM3-1.7B-QAD-Q4_0.gguf",
    bytes: 1_049_615_680,
    sha256: "43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452",
    license: "LFM Open License v1.0",
    min_available: 2048 * MIB,
    draft: Some(DraftSpec {
        file: "LFM3-1.7B-DFlash2-Q4_0.gguf",
        bytes: 231_948_000,
        sha256: "21f902addbb3c402f022a63fc2b06f94393eccc091de3c9da7f61451ddd63707",
    }),
};

/// Every model the Models window offers, best first.
pub const CATALOG: [&ModelSpec; 3] = [&QWEN3_5_4B, &MINISTRAL_3_3B, &QWEN3_5_2B];

/// Every model `local-model.json` may name: [`CATALOG`], then the opt-in pair.
pub const KNOWN: [&ModelSpec; 4] = [
    &QWEN3_5_4B,
    &MINISTRAL_3_3B,
    &QWEN3_5_2B,
    &LFM3_1_7B_DFLASH2,
];

impl ModelSpec {
    pub fn by_name(name: &str) -> Option<&'static ModelSpec> {
        KNOWN
            .into_iter()
            .find(|spec| spec.name.eq_ignore_ascii_case(name))
    }
}

/// A PC sold as 8 GB reports a little less after hardware reservations, so
/// anything from 7 GiB up counts as 8 GB.
const EIGHT_GB_PC: u64 = 7 * GIB;

/// The local planner is off unless the user turns it on, except on PCs with
/// 8 GB of memory or more.
pub fn enabled_by_default(total_memory: u64) -> bool {
    total_memory >= EIGHT_GB_PC
}

/// Qwen3.5-4B where memory allows; on a smaller PC the lighter
/// Ministral-3-3B. The user can choose any model in [`KNOWN`].
pub fn default_model(total_memory: u64) -> &'static ModelSpec {
    if total_memory >= EIGHT_GB_PC {
        &QWEN3_5_4B
    } else {
        &MINISTRAL_3_3B
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn the_local_planner_is_off_by_default_below_8_gb() {
        assert!(!enabled_by_default(4 * GIB));
        assert!(!enabled_by_default(6 * GIB));
        assert!(enabled_by_default(7 * GIB + 800 * MIB));
        assert!(enabled_by_default(16 * GIB));
    }

    #[test]
    fn qwen_4b_is_the_default_where_memory_allows() {
        assert_eq!(default_model(16 * GIB).name, "Qwen3.5-4B");
        assert_eq!(default_model(4 * GIB).name, "Ministral-3-3B-Instruct-2512");
        assert_eq!(ModelSpec::by_name("qwen3.5-2b"), Some(&QWEN3_5_2B));
        assert_eq!(ModelSpec::by_name("unknown"), None);
    }

    #[test]
    fn every_download_is_pinned() {
        assert!(RUNTIME_URL.contains(RUNTIME_TAG));
        for spec in CATALOG {
            assert!(spec.url.starts_with("https://huggingface.co/"));
            assert!(spec.url.ends_with(spec.file));
            let revision = spec.url.split("/resolve/").nth(1).unwrap();
            let revision = revision.split('/').next().unwrap();
            assert_eq!(revision.len(), 40, "{} is pinned to a commit", spec.name);
            assert_eq!(spec.sha256.len(), 64);
            assert!(spec.min_available > spec.bytes);
        }
    }

    const RUNTIME_IMPORTS: &str = include_str!("runtime-imports.txt");

    /// Whether `manifest` says it was read from the archive at `url` with `sha256`.
    fn manifest_is_for(manifest: &str, url: &str, sha256: &str) -> bool {
        let file = url.rsplit('/').next().unwrap();
        manifest
            .lines()
            .any(|line| line == format!("# archive: {file} sha256: {sha256}"))
    }

    #[test]
    fn the_runtime_imports_manifest_matches_the_pinned_archive() {
        assert!(manifest_is_for(
            RUNTIME_IMPORTS,
            RUNTIME_URL,
            RUNTIME_SHA256
        ));
        let bumped = RUNTIME_URL.replace(RUNTIME_TAG, "b99999");
        assert!(!manifest_is_for(RUNTIME_IMPORTS, &bumped, RUNTIME_SHA256));
        let other_sha = "0".repeat(64);
        assert!(!manifest_is_for(RUNTIME_IMPORTS, RUNTIME_URL, &other_sha));
    }

    /// Each file in the pinned archive with the DLLs it imports, lowercased.
    #[cfg(windows)]
    fn archive_imports() -> BTreeMap<String, Vec<String>> {
        RUNTIME_IMPORTS
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let (file, imports) = line.split_once(':').unwrap();
                let imports = imports.split_whitespace().map(str::to_lowercase);
                (file.to_lowercase(), imports.collect())
            })
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn runtime_files_are_exactly_what_the_server_loads() {
        let archive = archive_imports();
        let required: BTreeSet<String> = RUNTIME_FILES.iter().map(|f| f.to_lowercase()).collect();
        let unpacked: BTreeSet<String> = RUNTIME_FILES
            .iter()
            .chain(RUNTIME_CPU_VARIANTS)
            .map(|f| f.to_lowercase())
            .collect();

        let mut loaded = BTreeSet::new();
        let mut pending: Vec<String> = archive
            .keys()
            .filter(|file| file.starts_with("ggml-cpu-"))
            .cloned()
            .chain([SERVER_EXE.to_lowercase()])
            .collect();
        while let Some(file) = pending.pop() {
            if !loaded.insert(file.clone()) {
                continue;
            }
            let imports = &archive[&file];
            for import in imports.iter().filter(|dll| archive.contains_key(*dll)) {
                assert!(
                    required.contains(import),
                    "{file} imports {import}, which RUNTIME_FILES lacks"
                );
                pending.push(import.clone());
            }
        }
        assert_eq!(unpacked, loaded);
    }
}
