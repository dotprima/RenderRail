pub mod cleanup;
pub mod detector;
pub mod job_worker;

pub use detector::{
    build_detector, resolve_safe_output_path, CompletionDetector, CompletionOutcome,
    DetectionContext, ExitCodeDetector, OutputFileVerifier, PromptMarkerDetector,
};
pub use job_worker::JobWorker;
