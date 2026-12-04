//! OMP (Oh My Pi) executor: a thin wrapper over the shared ACP harness.
//!
//! OMP is a local binary that speaks ACP natively (`omp --mode acp`), so unlike
//! Copilot there is no registry lookup, no login helper and no fallback models:
//! the model and mode lists come from the session itself, which the generic ACP
//! discovery reads.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use derivative::Derivative;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::acp::{
    AcpAgentHarnessV2,
    discovery::{self, DiscoverySpec},
    session_config::DesiredConfig,
};
use crate::{
    approvals::ExecutorApprovalService,
    command::{CmdOverrides, CommandBuildError, CommandBuilder, apply_overrides},
    env::ExecutionEnv,
    executors::{
        AppendPrompt, AvailabilityInfo, BaseCodingAgent, ExecutorError, SpawnedChild,
        StandardCodingAgentExecutor,
    },
    model_selector::PermissionPolicy,
    profile::ExecutorConfig,
};

/// OMP keeps its auth state, sessions and caches here (`~/.omp`), which is also
/// what makes it "installed": the binary itself may be anywhere on `PATH`.
const OMP_STATE_DIR: &str = ".omp";

#[derive(Derivative, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[derivative(Debug, PartialEq)]
pub struct Omp {
    #[serde(default)]
    pub append_prompt: AppendPrompt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        title = "Model",
        description = "Model to use (e.g. glm-5.3, deepseek-v4.1-flash)"
    )]
    pub model: Option<String>,
    #[serde(flatten)]
    pub cmd: CmdOverrides,
    /// Mode selected through `agent_id` for this run. Set over ACP after the
    /// session opens; `DesiredConfig` resolves Plan runs to OMP's plan mode.
    #[serde(skip)]
    #[ts(skip)]
    pub agent_mode: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub permission: Option<PermissionPolicy>,
    #[serde(skip)]
    #[ts(skip)]
    #[derivative(Debug = "ignore", PartialEq = "ignore")]
    pub approvals: Option<Arc<dyn ExecutorApprovalService>>,
}

impl Omp {
    /// `omp --mode acp`, or just the override base when the user replaced it.
    fn base_command(&self) -> CommandBuilder {
        let base = self
            .cmd
            .base_command_override
            .clone()
            .unwrap_or_else(|| "omp".to_string());
        CommandBuilder::new(base).params(["--mode", "acp"])
    }

    fn build_command_builder(&self) -> Result<CommandBuilder, CommandBuildError> {
        // Model, mode and permissions are applied over ACP after the session
        // opens (`desired_config`), so a model OMP no longer offers is skipped
        // with a warning instead of failing the run.
        apply_overrides(self.base_command(), &self.cmd)
    }

    /// Model, mode and permissions applied over ACP after the session starts.
    fn desired_config(&self) -> DesiredConfig {
        DesiredConfig {
            model: self.model.clone(),
            reasoning: None,
            mode: self.agent_mode.clone(),
            permission: self.permission.clone(),
            extra: vec![],
        }
    }

    /// Built from the command only: no side effects, and nothing that changes
    /// between OMP releases, so an update still finds the cached model list.
    fn key_input(&self) -> Result<serde_json::Value, ExecutorError> {
        let command = apply_overrides(self.base_command(), &self.cmd)?;
        let env = self.cmd.env.clone().unwrap_or_default();
        Ok(discovery::command_key_input(&command, &env))
    }

    fn harness(&self) -> AcpAgentHarnessV2 {
        let harness = AcpAgentHarnessV2::new();
        match self.key_input() {
            Ok(input) => {
                harness.with_discovery_key(discovery::cache_key(&BaseCodingAgent::omp(), &input))
            }
            Err(_) => harness,
        }
    }

    /// Base command and user overrides only: no run flags, and no side effects.
    fn discovery_spec(&self) -> Result<DiscoverySpec, ExecutorError> {
        let command = apply_overrides(self.base_command(), &self.cmd)?;
        let env = self.cmd.env.clone().unwrap_or_default();
        Ok(DiscoverySpec {
            base_executor: BaseCodingAgent::omp(),
            key_input: self.key_input()?,
            command,
            env,
            prepare: None,
            fallback: None,
        })
    }
}

#[async_trait]
impl StandardCodingAgentExecutor for Omp {
    fn use_approvals(&mut self, approvals: Arc<dyn ExecutorApprovalService>) {
        self.approvals = Some(approvals);
    }

    fn apply_overrides(&mut self, executor_config: &ExecutorConfig) {
        if let Some(model_id) = &executor_config.model_id {
            self.model = Some(model_id.clone());
        }

        if let Some(agent_id) = &executor_config.agent_id {
            self.agent_mode = Some(agent_id.clone());
        }

        if let Some(permission_policy) = &executor_config.permission_policy {
            self.permission = Some(permission_policy.clone());
        }
    }

    async fn spawn(
        &self,
        current_dir: &Path,
        prompt: &str,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let harness = self.harness().with_config(self.desired_config());
        let combined_prompt = self.append_prompt.combine_prompt(prompt);
        let omp_command = self.build_command_builder()?.build_initial()?;
        harness
            .spawn_with_command(
                current_dir,
                combined_prompt,
                omp_command,
                env,
                &self.cmd,
                self.approvals.clone(),
            )
            .await
    }

    async fn spawn_follow_up(
        &self,
        current_dir: &Path,
        prompt: &str,
        session_id: &str,
        _reset_to_message_id: Option<&str>,
        env: &ExecutionEnv,
    ) -> Result<SpawnedChild, ExecutorError> {
        let harness = self.harness().with_config(self.desired_config());
        let combined_prompt = self.append_prompt.combine_prompt(prompt);
        let omp_command = self.build_command_builder()?.build_follow_up(&[])?;
        harness
            .spawn_follow_up_with_command(
                current_dir,
                combined_prompt,
                session_id,
                omp_command,
                env,
                &self.cmd,
                self.approvals.clone(),
            )
            .await
    }

    fn normalize_logs(
        &self,
        msg_store: std::sync::Arc<workspace_utils::msg_store::MsgStore>,
        worktree_path: &Path,
    ) -> Vec<tokio::task::JoinHandle<()>> {
        super::acp::normalize_logs(msg_store, worktree_path)
    }

    fn default_mcp_config_path(&self) -> Option<std::path::PathBuf> {
        // OMP reads its MCP servers from this file; the shape is the canonical
        // `mcpServers` map that the passthrough adapter already produces.
        Some(
            dirs::home_dir()?
                .join(OMP_STATE_DIR)
                .join("agent")
                .join("mcp.json"),
        )
    }

    fn get_availability_info(&self) -> AvailabilityInfo {
        // Same shape as the other ACP-family agents: an existing state dir
        // means OMP has been installed and run at least once.
        let installed = dirs::home_dir().is_some_and(|home| home.join(OMP_STATE_DIR).exists());
        if installed {
            AvailabilityInfo::InstallationFound
        } else {
            AvailabilityInfo::NotFound
        }
    }

    fn get_preset_options(&self) -> ExecutorConfig {
        ExecutorConfig {
            executor: BaseCodingAgent::omp(),
            variant: None,
            model_id: self.model.clone(),
            agent_id: None,
            reasoning_id: None,
            permission_policy: Some(PermissionPolicy::Auto),
        }
    }

    async fn discover_options(
        &self,
        _workdir: Option<&std::path::Path>,
        _repo_path: Option<&std::path::Path>,
    ) -> Result<futures::stream::BoxStream<'static, json_patch::Patch>, ExecutorError> {
        Ok(discovery::discover(self.discovery_spec()?))
    }

    async fn warm_options_cache(&self) {
        if let Ok(key_input) = self.key_input() {
            discovery::warm(discovery::cache_key(&BaseCodingAgent::omp(), &key_input)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_omp_acp_mode() {
        let omp = Omp {
            append_prompt: AppendPrompt::default(),
            model: None,
            cmd: CmdOverrides::default(),
            agent_mode: None,
            permission: None,
            approvals: None,
        };
        let command = omp.build_command_builder().unwrap();
        assert_eq!(command.base, "omp");
        assert_eq!(
            command.params,
            Some(vec!["--mode".to_string(), "acp".to_string()])
        );
    }

    #[test]
    fn base_command_override_replaces_base_only() {
        let omp = Omp {
            append_prompt: AppendPrompt::default(),
            model: None,
            cmd: CmdOverrides {
                base_command_override: Some("/usr/local/bin/omp".to_string()),
                ..Default::default()
            },
            agent_mode: None,
            permission: None,
            approvals: None,
        };
        let command = omp.build_command_builder().unwrap();
        assert_eq!(command.base, "/usr/local/bin/omp");
        assert_eq!(
            command.params,
            Some(vec!["--mode".to_string(), "acp".to_string()])
        );
    }

    #[test]
    fn apply_overrides_sets_model_mode_and_permission() {
        let mut omp = Omp {
            append_prompt: AppendPrompt::default(),
            model: None,
            cmd: CmdOverrides::default(),
            agent_mode: None,
            permission: None,
            approvals: None,
        };
        omp.apply_overrides(&ExecutorConfig {
            executor: BaseCodingAgent::omp(),
            variant: None,
            model_id: Some("glm-5.3".to_string()),
            agent_id: Some("plan".to_string()),
            reasoning_id: None,
            permission_policy: Some(PermissionPolicy::Plan),
        });

        let config = omp.desired_config();
        assert_eq!(config.model.as_deref(), Some("glm-5.3"));
        assert_eq!(config.mode.as_deref(), Some("plan"));
        assert_eq!(config.permission, Some(PermissionPolicy::Plan));
    }

    #[test]
    fn mcp_config_targets_omp_mcp_json() {
        use crate::executors::CodingAgent;
        let omp = Omp {
            append_prompt: AppendPrompt::default(),
            model: None,
            cmd: CmdOverrides::default(),
            agent_mode: None,
            permission: None,
            approvals: None,
        };
        let path = omp
            .default_mcp_config_path()
            .expect("OMP must expose its MCP config file");
        assert!(
            path.ends_with(".omp/agent/mcp.json"),
            "unexpected MCP config path: {path:?}"
        );
        assert!(CodingAgent::Omp(omp).supports_mcp());
    }

    #[test]
    fn preset_defaults_to_auto_permission() {
        let omp = Omp {
            append_prompt: AppendPrompt::default(),
            model: None,
            cmd: CmdOverrides::default(),
            agent_mode: None,
            permission: None,
            approvals: None,
        };
        assert_eq!(
            omp.get_preset_options().permission_policy,
            Some(PermissionPolicy::Auto)
        );
    }
}
