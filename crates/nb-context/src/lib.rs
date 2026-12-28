nb_core::these_are_tests!();

pub mod code_index;
pub mod code_text;
pub mod compiler;
#[cfg(test)]
#[path = "../../test-tools/git_settings.rs"]
mod git_settings;
pub mod guidance;
pub mod obsidian;
pub mod radar;
pub mod recall;
pub mod repowise;
pub mod rules;

pub use code_index::{
    CodeIndexManager, CodeSymbol, CodemapEdge, CodemapGraph, CodemapNode, DiagnosticSeverity, DiagnosticsSnapshot, FileDiagnosticCounts,
    FileStamp, LspDiagnostic, LspServerStatus, ServerState, SymbolKind, SymbolReference, has_extension, list_files, normalize_rel_path,
    shared_code_index,
};
pub use code_text::{references_text, symbols_text};
pub use compiler::{
    CompiledContextPack, MediaAttachment, compile_master_context, compile_master_context_with_team, compile_team_radar_block,
    firewall_media,
};
pub use guidance::Guidance;
pub use obsidian::{ObsidianBridge, ObsidianCard};
pub use radar::{GitRadar, ProjectRadar, scan_project_radar};
pub use recall::{RecallHit, RecallResponse, hybrid_recall};
pub use repowise::{RepowiseBridge, RepowiseSnapshot};
