//! In-memory simulated [`Platform`] adapter for deterministic restoration and crash tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use speedia_core::hardware::{RamHardwareDetails, SystemGpuInfo};
use speedia_core::telemetry::{HardwareTelemetrySample, TelemetryUnavailableCode};

use crate::{Platform, PlatformError, PowerPlan, PowerSource, ProcessIdentity, ProcessPriority};

/// Recorded mutating call executed against [`MockPlatform`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MockPlatformCall {
    SetPowerPlan(String),
    SetProcessPriority(u32, ProcessPriority),
}

#[derive(Debug, Clone)]
struct MockProcessInfo {
    priority: ProcessPriority,
    created_at_100ns: u64,
    image_name: Option<String>,
}

#[derive(Debug, Clone)]
struct MockPlatformState {
    name: &'static str,
    supported: bool,
    supports_tray: bool,
    power_source: PowerSource,
    active_plan_id: String,
    plans: Vec<PowerPlan>,
    high_performance_plan_id: Option<String>,
    running_processes: HashMap<u32, MockProcessInfo>,
    next_creation_tick: u64,
    fail_active_plan: bool,
    fail_set_power_plan: bool,
    set_power_plan_delay_ms: u64,
    fail_set_priority: bool,
    can_elevate_priority: bool,
    auto_register_pids: bool,
    calls: Vec<MockPlatformCall>,
    list_power_plans_calls: usize,
    high_performance_plan_id_calls: usize,
    hardware_telemetry: HardwareTelemetrySample,
    hardware_telemetry_calls: usize,
}

/// Thread-safe simulated [`Platform`] used to test power plans, priorities, and crash recovery.
#[derive(Debug, Clone)]
pub struct MockPlatform {
    state: Arc<Mutex<MockPlatformState>>,
}

impl MockPlatform {
    /// Simulated Windows machine with both Balanced and High Performance power schemes.
    pub fn windows_with_high_performance() -> Self {
        let balanced = PowerPlan {
            id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
            name: "Balanced".to_owned(),
            degraded: false,
        };
        let high_perf = PowerPlan {
            id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
            name: "High performance".to_owned(),
            degraded: false,
        };
        Self {
            state: Arc::new(Mutex::new(MockPlatformState {
                name: "windows",
                supported: true,
                supports_tray: true,
                power_source: PowerSource::Ac,
                active_plan_id: balanced.id.clone(),
                plans: vec![balanced, high_perf.clone()],
                high_performance_plan_id: Some(high_perf.id),
                running_processes: HashMap::new(),
                next_creation_tick: 1_000,
                fail_active_plan: false,
                fail_set_power_plan: false,
                set_power_plan_delay_ms: 0,
                fail_set_priority: false,
                can_elevate_priority: true,
                auto_register_pids: false,
                calls: Vec::new(),
                list_power_plans_calls: 0,
                high_performance_plan_id_calls: 0,
                hardware_telemetry: HardwareTelemetrySample::all_unavailable(
                    "Mock GPU and temperature telemetry unavailable",
                    TelemetryUnavailableCode::GpuTelemetryUnavailable,
                ),
                hardware_telemetry_calls: 0,
            })),
        }
    }

    /// Simulated Modern Standby Windows machine where only Balanced exists (no High Performance).
    pub fn windows_modern_standby() -> Self {
        let balanced = PowerPlan {
            id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
            name: "Equilibrado".to_owned(),
            degraded: false,
        };
        Self {
            state: Arc::new(Mutex::new(MockPlatformState {
                name: "windows",
                supported: true,
                supports_tray: true,
                power_source: PowerSource::Ac,
                active_plan_id: balanced.id.clone(),
                plans: vec![balanced],
                high_performance_plan_id: None,
                running_processes: HashMap::new(),
                next_creation_tick: 1_000,
                fail_active_plan: false,
                fail_set_power_plan: false,
                set_power_plan_delay_ms: 0,
                fail_set_priority: false,
                can_elevate_priority: true,
                auto_register_pids: false,
                calls: Vec::new(),
                list_power_plans_calls: 0,
                high_performance_plan_id_calls: 0,
                hardware_telemetry: HardwareTelemetrySample::all_unavailable(
                    "Mock GPU and temperature telemetry unavailable",
                    TelemetryUnavailableCode::GpuTelemetryUnavailable,
                ),
                hardware_telemetry_calls: 0,
            })),
        }
    }

    /// Simulated Linux machine using `power-profiles-daemon` (`balanced` + `performance`).
    pub fn linux_with_performance() -> Self {
        let balanced = PowerPlan {
            id: "balanced".to_owned(),
            name: "Balanced".to_owned(),
            degraded: false,
        };
        let performance = PowerPlan {
            id: "performance".to_owned(),
            name: "Performance".to_owned(),
            degraded: false,
        };
        Self {
            state: Arc::new(Mutex::new(MockPlatformState {
                name: "linux",
                supported: true,
                supports_tray: true,
                power_source: PowerSource::Ac,
                active_plan_id: balanced.id.clone(),
                plans: vec![balanced, performance.clone()],
                high_performance_plan_id: Some(performance.id),
                running_processes: HashMap::new(),
                next_creation_tick: 1_000,
                fail_active_plan: false,
                fail_set_power_plan: false,
                set_power_plan_delay_ms: 0,
                fail_set_priority: false,
                can_elevate_priority: true,
                auto_register_pids: false,
                calls: Vec::new(),
                list_power_plans_calls: 0,
                high_performance_plan_id_calls: 0,
                hardware_telemetry: HardwareTelemetrySample::all_unavailable(
                    "Mock GPU and temperature telemetry unavailable",
                    TelemetryUnavailableCode::GpuTelemetryUnavailable,
                ),
                hardware_telemetry_calls: 0,
            })),
        }
    }

    /// Simulated unsupported platform returning `PlatformError::Unsupported`.
    pub fn unsupported() -> Self {
        Self {
            state: Arc::new(Mutex::new(MockPlatformState {
                name: "linux",
                supported: false,
                supports_tray: false,
                power_source: PowerSource::Unknown,
                active_plan_id: String::new(),
                plans: Vec::new(),
                high_performance_plan_id: None,
                running_processes: HashMap::new(),
                next_creation_tick: 1_000,
                fail_active_plan: false,
                fail_set_power_plan: false,
                set_power_plan_delay_ms: 0,
                fail_set_priority: false,
                can_elevate_priority: false,
                auto_register_pids: false,
                calls: Vec::new(),
                list_power_plans_calls: 0,
                high_performance_plan_id_calls: 0,
                hardware_telemetry: HardwareTelemetrySample::all_unavailable(
                    "Mock GPU and temperature telemetry unavailable",
                    TelemetryUnavailableCode::GpuTelemetryUnavailable,
                ),
                hardware_telemetry_calls: 0,
            })),
        }
    }

    pub fn set_auto_register_pids(&self, enabled: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.auto_register_pids = enabled;
        }
    }

    pub fn active_plan(&self) -> Option<PowerPlan> {
        let guard = self.state.lock().ok()?;
        guard
            .plans
            .iter()
            .find(|p| p.id == guard.active_plan_id)
            .cloned()
    }

    pub fn set_power_source(&self, source: PowerSource) {
        if let Ok(mut guard) = self.state.lock() {
            guard.power_source = source;
        }
    }

    pub fn set_active_plan_direct(&self, plan_id: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.active_plan_id = plan_id.to_owned();
        }
    }

    pub fn add_running_pid(&self, pid: u32, priority: ProcessPriority) {
        if let Ok(mut guard) = self.state.lock() {
            let ts = guard.next_creation_tick;
            guard.next_creation_tick += 100;
            guard.running_processes.insert(
                pid,
                MockProcessInfo {
                    priority,
                    created_at_100ns: ts,
                    image_name: Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
                },
            );
        }
    }

    pub fn add_running_pid_with_identity(
        &self,
        pid: u32,
        priority: ProcessPriority,
        created_at_100ns: u64,
        image_name: Option<String>,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard.running_processes.insert(
                pid,
                MockProcessInfo {
                    priority,
                    created_at_100ns,
                    image_name,
                },
            );
        }
    }

    pub fn set_can_elevate_priority(&self, allowed: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.can_elevate_priority = allowed;
        }
    }

    pub fn remove_running_pid(&self, pid: u32) {
        if let Ok(mut guard) = self.state.lock() {
            guard.running_processes.remove(&pid);
        }
    }

    pub fn recorded_priority(&self, pid: u32) -> Option<ProcessPriority> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.running_processes.get(&pid).map(|info| info.priority))
    }

    pub fn set_fail_power_plan(&self, fail: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_set_power_plan = fail;
        }
    }

    pub fn set_power_plan_delay_ms(&self, delay_ms: u64) {
        if let Ok(mut guard) = self.state.lock() {
            guard.set_power_plan_delay_ms = delay_ms;
        }
    }

    pub fn set_fail_priority(&self, fail: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.fail_set_priority = fail;
        }
    }

    pub fn calls(&self) -> Vec<MockPlatformCall> {
        self.state
            .lock()
            .map(|g| g.calls.clone())
            .unwrap_or_default()
    }

    pub fn clear_calls(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.calls.clear();
            guard.list_power_plans_calls = 0;
            guard.high_performance_plan_id_calls = 0;
        }
    }

    pub fn power_plan_query_counts(&self) -> (usize, usize) {
        self.state
            .lock()
            .map(|g| (g.list_power_plans_calls, g.high_performance_plan_id_calls))
            .unwrap_or((0, 0))
    }

    pub fn set_hardware_telemetry(&self, sample: HardwareTelemetrySample) {
        if let Ok(mut guard) = self.state.lock() {
            guard.hardware_telemetry = sample;
        }
    }

    pub fn hardware_telemetry_call_count(&self) -> usize {
        self.state
            .lock()
            .map(|g| g.hardware_telemetry_calls)
            .unwrap_or(0)
    }

    pub fn reset_hardware_telemetry_call_count(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.hardware_telemetry_calls = 0;
        }
    }
}

impl Platform for MockPlatform {
    fn name(&self) -> &'static str {
        self.state.lock().map(|g| g.name).unwrap_or("mock")
    }

    fn is_supported(&self) -> bool {
        self.state.lock().map(|g| g.supported).unwrap_or(false)
    }

    fn supports_tray(&self) -> bool {
        self.state.lock().map(|g| g.supports_tray).unwrap_or(false)
    }

    fn power_source(&self) -> Result<PowerSource, PlatformError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "power_source",
            });
        }
        Ok(guard.power_source)
    }

    fn active_power_plan(&self) -> Result<PowerPlan, PlatformError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "active_power_plan",
            });
        }
        if guard.fail_active_plan {
            return Err(PlatformError::CommandFailed(
                "simulated active_power_plan failure".to_owned(),
            ));
        }
        guard
            .plans
            .iter()
            .find(|p| p.id == guard.active_plan_id)
            .cloned()
            .ok_or_else(|| PlatformError::InvalidState("missing active mock plan".to_owned()))
    }

    fn list_power_plans(&self) -> Result<Vec<PowerPlan>, PlatformError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "list_power_plans",
            });
        }
        guard.list_power_plans_calls += 1;
        Ok(guard.plans.clone())
    }

    fn set_power_plan(&self, plan_id: &str) -> Result<(), PlatformError> {
        let delay_ms = self
            .state
            .lock()
            .map(|g| g.set_power_plan_delay_ms)
            .unwrap_or(0);
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "set_power_plan",
            });
        }
        guard
            .calls
            .push(MockPlatformCall::SetPowerPlan(plan_id.to_owned()));
        if guard.fail_set_power_plan {
            return Err(PlatformError::CommandFailed(
                "simulated powercfg /setactive failure".to_owned(),
            ));
        }
        if !guard.plans.iter().any(|p| p.id == plan_id) {
            return Err(PlatformError::InvalidState(format!(
                "power plan '{plan_id}' does not exist"
            )));
        }
        guard.active_plan_id = plan_id.to_owned();
        Ok(())
    }

    fn high_performance_plan_id(&self) -> Result<Option<String>, PlatformError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "high_performance_plan_id",
            });
        }
        guard.high_performance_plan_id_calls += 1;
        Ok(guard.high_performance_plan_id.clone())
    }

    fn select_high_performance_from_plans(&self, plans: &[PowerPlan]) -> Option<String> {
        if plans.is_empty() {
            return None;
        }
        self.state
            .lock()
            .ok()
            .and_then(|g| g.high_performance_plan_id.clone())
    }

    fn can_elevate_process_priority(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.can_elevate_priority)
            .unwrap_or(false)
    }

    fn set_process_priority(
        &self,
        pid: u32,
        priority: ProcessPriority,
    ) -> Result<(), PlatformError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "set_process_priority",
            });
        }
        guard
            .calls
            .push(MockPlatformCall::SetProcessPriority(pid, priority));
        if guard.fail_set_priority {
            return Err(PlatformError::CommandFailed(
                "simulated SetPriorityClass failure".to_owned(),
            ));
        }
        if !guard.running_processes.contains_key(&pid) && (!guard.auto_register_pids || pid == 0) {
            return Err(PlatformError::CommandFailed(format!(
                "process {pid} is not running"
            )));
        }
        if let Some(info) = guard.running_processes.get_mut(&pid) {
            info.priority = priority;
        } else {
            let ts = guard.next_creation_tick;
            guard.next_creation_tick += 100;
            guard.running_processes.insert(
                pid,
                MockProcessInfo {
                    priority,
                    created_at_100ns: ts,
                    image_name: Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned()),
                },
            );
        }
        Ok(())
    }

    fn process_priority(&self, pid: u32) -> Result<ProcessPriority, PlatformError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| PlatformError::InvalidState("mock mutex poisoned".to_owned()))?;
        if !guard.supported {
            return Err(PlatformError::Unsupported {
                platform: guard.name,
                operation: "process_priority",
            });
        }
        if let Some(info) = guard.running_processes.get(&pid) {
            Ok(info.priority)
        } else if guard.auto_register_pids && pid > 0 {
            Ok(ProcessPriority::Normal)
        } else {
            Err(PlatformError::CommandFailed(format!(
                "process {pid} not found"
            )))
        }
    }

    fn is_process_running(&self, pid: u32) -> bool {
        self.state
            .lock()
            .map(|g| g.running_processes.contains_key(&pid))
            .unwrap_or(false)
    }

    fn process_identity(&self, pid: u32) -> Option<ProcessIdentity> {
        let mut guard = self.state.lock().ok()?;
        if !guard.supported || pid == 0 {
            return None;
        }
        if let Some(info) = guard.running_processes.get(&pid) {
            return Some(ProcessIdentity {
                pid,
                created_at_100ns: info.created_at_100ns,
                image_name: info.image_name.clone(),
            });
        }
        if guard.auto_register_pids {
            let ts = guard.next_creation_tick;
            guard.next_creation_tick += 100;
            let image_name = Some("C:\\SpeedIA\\engines\\llama-server.exe".to_owned());
            guard.running_processes.insert(
                pid,
                MockProcessInfo {
                    priority: ProcessPriority::Normal,
                    created_at_100ns: ts,
                    image_name: image_name.clone(),
                },
            );
            return Some(ProcessIdentity {
                pid,
                created_at_100ns: ts,
                image_name,
            });
        }
        None
    }

    fn ram_hardware_details(&self) -> Result<RamHardwareDetails, PlatformError> {
        Ok(RamHardwareDetails::default())
    }

    fn system_gpus(&self) -> Result<Vec<SystemGpuInfo>, PlatformError> {
        Ok(Vec::new())
    }

    fn hardware_telemetry(&self) -> HardwareTelemetrySample {
        if let Ok(mut guard) = self.state.lock() {
            guard.hardware_telemetry_calls = guard.hardware_telemetry_calls.saturating_add(1);
            return guard.hardware_telemetry.clone();
        }
        HardwareTelemetrySample::all_unavailable(
            "Mock telemetry mutex poisoned",
            TelemetryUnavailableCode::GpuTelemetryUnavailable,
        )
    }
}
