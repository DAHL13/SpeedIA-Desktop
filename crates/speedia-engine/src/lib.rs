//! Inference engine abstraction for SpeedIA (`llama.cpp`, and later `Ollama`).

pub mod error;
pub mod probe;
pub mod traits;

pub use error::EngineError;
pub use probe::{
    EngineFitCapability, discover_llama_binary, probe_engine_devices, probe_fit_capability,
};
pub use traits::{
    DEFAULT_HOST, DEFAULT_PORT, Engine, EngineCapabilities, EngineKind, EngineLaunchRequest,
    EngineStatus,
};

#[cfg(test)]
mod tests {
    use super::*;

    struct MockEngine {
        status: EngineStatus,
    }

    impl MockEngine {
        fn new() -> Self {
            Self {
                status: EngineStatus::Stopped,
            }
        }
    }

    impl Engine for MockEngine {
        fn id(&self) -> &'static str {
            "mock_llama"
        }

        fn kind(&self) -> EngineKind {
            EngineKind::LlamaCpp
        }

        fn probe(&self) -> Result<EngineCapabilities, EngineError> {
            Ok(EngineCapabilities {
                version: Some("0.0.0-mock".to_owned()),
                supported_flags: vec!["--host".to_owned(), "--port".to_owned()],
                backends: vec!["cpu".to_owned()],
            })
        }

        fn build_command(&self, request: &EngineLaunchRequest) -> Result<Vec<String>, EngineError> {
            request.validate()?;
            let mut cmd = vec![
                "llama-server".to_owned(),
                "-m".to_owned(),
                request.model_path.to_string_lossy().into_owned(),
                "--host".to_owned(),
                request.host.clone(),
                "--port".to_owned(),
                request.port.to_string(),
            ];
            cmd.extend(request.extra_args.iter().cloned());
            Ok(cmd)
        }

        fn start(&mut self, request: &EngineLaunchRequest) -> Result<(), EngineError> {
            request.validate()?;
            if matches!(self.status, EngineStatus::Running { .. }) {
                return Err(EngineError::AlreadyRunning {
                    engine: self.id().to_owned(),
                });
            }
            self.status = EngineStatus::Running {
                pid: Some(4242),
                endpoint: format!("http://{}:{}", request.host, request.port),
            };
            Ok(())
        }

        fn stop(&mut self) -> Result<(), EngineError> {
            if self.status == EngineStatus::Stopped {
                return Err(EngineError::NotRunning {
                    engine: self.id().to_owned(),
                });
            }
            self.status = EngineStatus::Stopped;
            Ok(())
        }

        fn status(&self) -> EngineStatus {
            self.status.clone()
        }
    }

    #[test]
    fn engine_trait_is_object_safe_and_manages_lifecycle() {
        let mut engine: Box<dyn Engine> = Box::new(MockEngine::new());
        assert_eq!(engine.id(), "mock_llama");
        assert_eq!(engine.kind(), EngineKind::LlamaCpp);
        assert_eq!(engine.status(), EngineStatus::Stopped);

        let req = EngineLaunchRequest::new("models/demo.gguf");
        let cmd = engine.build_command(&req).expect("build command");
        assert_eq!(
            cmd,
            vec![
                "llama-server",
                "-m",
                "models/demo.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
            ]
        );

        engine.start(&req).expect("start mock engine");
        assert_eq!(
            engine.status(),
            EngineStatus::Running {
                pid: Some(4242),
                endpoint: "http://127.0.0.1:8080".to_owned(),
            }
        );
        assert_eq!(
            engine.start(&req),
            Err(EngineError::AlreadyRunning {
                engine: "mock_llama".to_owned(),
            })
        );

        engine.stop().expect("stop mock engine");
        assert_eq!(engine.status(), EngineStatus::Stopped);
        assert_eq!(
            engine.stop(),
            Err(EngineError::NotRunning {
                engine: "mock_llama".to_owned(),
            })
        );
    }

    #[test]
    fn launch_request_enforces_loopback_and_nonzero_port() {
        let ok_req = EngineLaunchRequest::new("model.gguf");
        assert_eq!(ok_req.validate(), Ok(()));

        let mut bad_host = EngineLaunchRequest::new("model.gguf");
        bad_host.host = "0.0.0.0".to_owned();
        assert!(matches!(
            bad_host.validate(),
            Err(EngineError::InvalidConfig(_))
        ));

        let mut zero_port = EngineLaunchRequest::new("model.gguf");
        zero_port.port = 0;
        assert!(matches!(
            zero_port.validate(),
            Err(EngineError::InvalidConfig(_))
        ));
    }
}
