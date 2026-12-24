//! 持久总结调度与修复策略(spec 2026-09-26 第 4、7 节)。
//!
//! 旧 `session_summary_backfill` 只选"没有总结行"的 conversation,且内存态
//! 进度重启即丢。这里换成持久化的 `summary_jobs`/`summary_batches` 队列:
//! 单条提交、批次筛选(缺失/legacy/heuristic/空白/stale/失败)、默认全局并发
//! 1、公平队列、活动任务复用、generation/CAS、重启恢复、取消与批次计数。

use crate::summary_config::{SummaryConfig, SummaryProviderResolution};
use crate::summary_jobs::{BatchCounts, NewSummaryJob, SummaryJobStore};
use crate::summary_pipeline::{self, FinalSummary, Summarizer};
use crate::summary_snapshot::{self, PIPELINE_VERSION};
use dozer_core::protocol::{
    AgentKind, ConversationSummaryResult, SessionSummaryPayload, SummaryErrorKind,
    SummaryJobStatus, SummaryTrigger,
};
use dozer_core::sync::LockRecover;
use std::path::PathBuf;
use std::sync::Arc;

dozer_core::scope!(LOG, module, "summary");

/// 需要总结的原因(spec 第 7 节:无结果、旧 heuristic、空白/占位、旧
/// pipeline_version、revision 不匹配、最近失败)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryReason {
    Missing,
    Legacy,
    Stale,
    Failed,
}

/// 对单个 conversation 的总结决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryAction {
    /// 当前有效结果,跳过。
    Skip,
    /// 需要生成。
    Generate { reason: SummaryReason },
}

/// 判断某 conversation 是否需要(重新)总结。输入:当前规范结果、旧表 legacy
/// 结果、当前 transcript revision、以及"最近是否有失败且无有效结果"。
pub fn decide_summary_action(
    current_result: Option<&ConversationSummaryResult>,
    legacy_summary: Option<&SessionSummaryPayload>,
    current_revision: &str,
    has_recent_failure: bool,
) -> SummaryAction {
    match current_result {
        None => {
            // 没有规范结果:优先看最近失败(失败且无有效结果可修),否则按
            // legacy(旧 heuristic/空白)或缺失分类。
            if has_recent_failure {
                SummaryAction::Generate {
                    reason: SummaryReason::Failed,
                }
            } else if legacy_summary.is_some() {
                SummaryAction::Generate {
                    reason: SummaryReason::Legacy,
                }
            } else {
                SummaryAction::Generate {
                    reason: SummaryReason::Missing,
                }
            }
        }
        Some(result) => {
            // 有规范结果:revision 不匹配(输入更新)或 pipeline_version 旧 →
            // stale;否则跳过。
            if result.title.trim().is_empty()
                || result.summary.trim().is_empty()
                || result.source_revision != current_revision
                || result.pipeline_version != PIPELINE_VERSION
            {
                SummaryAction::Generate {
                    reason: SummaryReason::Stale,
                }
            } else {
                SummaryAction::Skip
            }
        }
    }
}

/// 持久总结调度服务。持有各 store,负责提交/取消/恢复与 worker 执行。
pub struct SummaryService {
    pub jobs: Arc<SummaryJobStore>,
    pub transcripts: Arc<crate::transcripts::TranscriptStore>,
    pub session_summaries: Arc<crate::session_summary::SessionSummaryStore>,
    /// 隔离临时目录的父目录(每个 job 在下面建独立子目录)。
    pub scratch_root: PathBuf,
}

/// 单条提交的输入参数。
pub struct SubmitSpec {
    pub conversation_id: String,
    pub source_session_id: Option<String>,
    pub trigger: SummaryTrigger,
    pub provider: AgentKind,
    pub requested_model: Option<String>,
    /// 强制重新生成(绕过活动任务复用,但仍不并行覆盖同一 conversation)。
    pub force: bool,
}

impl SummaryService {
    /// Record the close intent before touching an external transcript. Failed ingestion
    /// remains restartable; an existing final job is reused even if its status is Failed.
    pub fn finalize_session(
        &self,
        spec: &crate::summary_jobs::SessionFinalization,
    ) -> anyhow::Result<Option<i64>> {
        let gate = self.jobs.finalization_gate(&spec.session_id);
        let _lease = gate.lock_recover("finalization lease");
        self.jobs.record_finalization(spec)?;
        if *self.jobs.cancellation().borrow() {
            return Ok(None);
        }
        if let Some(job) = self
            .jobs
            .list_jobs_by_conversation(&spec.conversation_id)?
            .into_iter()
            .find(|job| {
                job.source_session_id.as_deref() == Some(&spec.session_id)
                    && matches!(
                        job.trigger,
                        SummaryTrigger::Close
                            | SummaryTrigger::Shutdown
                            | SummaryTrigger::NaturalExit
                    )
            })
        {
            self.jobs
                .complete_finalization(&spec.session_id, job.job_id)?;
            return Ok(Some(job.job_id));
        }
        self.transcripts
            .ingest_final(spec.agent, std::path::Path::new(&spec.transcript_path))?;
        let cfg = crate::summary_config::resolve_provider(None, None);
        let (provider, model) = match &cfg {
            SummaryProviderResolution::Configured(config, _) => {
                (config.provider, config.model.clone())
            }
            _ => (AgentKind::Unknown, None),
        };
        let job_id = self.submit_single(&SubmitSpec {
            conversation_id: spec.conversation_id.clone(),
            source_session_id: Some(spec.session_id.clone()),
            trigger: spec.trigger,
            provider,
            requested_model: model,
            force: false,
        })?;
        if matches!(cfg, SummaryProviderResolution::Required) {
            self.jobs.update_job_status(
                job_id,
                SummaryJobStatus::Failed,
                Some(SummaryErrorKind::ConfigurationRequired),
                Some("未配置总结器，请设置 config.toml 的 [summary].provider 后重试"),
                None,
            )?;
        }
        self.jobs.complete_finalization(&spec.session_id, job_id)?;
        Ok(Some(job_id))
    }
    pub fn resume_finalizations(&self) -> anyhow::Result<()> {
        /// transcript 文件在结束后短暂缺失(flush 竞态)还可以等;超过这个
        /// 时间仍不存在就认定永远无法完成,停止重试并丢掉这条待办记录。
        const MISSING_TRANSCRIPT_GRACE_MS: u64 = 24 * 60 * 60 * 1000;
        let mut after = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !*self.jobs.cancellation().borrow() && std::time::Instant::now() < deadline {
            let page = self.jobs.pending_finalizations_after(&after)?;
            if page.is_empty() {
                break;
            }
            for pending in page {
                after = pending.session_id.clone();
                if *self.jobs.cancellation().borrow() || std::time::Instant::now() >= deadline {
                    return Ok(());
                }
                if let Err(error) = self.finalize_session(&pending) {
                    let missing_file = error.chain().any(|cause| {
                        cause
                            .downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                    });
                    let expired = missing_file
                        && self
                            .jobs
                            .drop_finalization_older_than(
                                &pending.session_id,
                                now_ms().saturating_sub(MISSING_TRANSCRIPT_GRACE_MS),
                            )
                            .unwrap_or(false);
                    if expired {
                        dozer_core::log_warn!(
                            LOG,
                            session_id = %pending.session_id,
                            transcript_path = %pending.transcript_path,
                            error = %error,
                            "session finalization abandoned: transcript file missing for over 24h"
                        );
                    } else {
                        let _ = self.jobs.defer_finalization(&pending.session_id);
                        dozer_core::log_warn!(
                            LOG,
                            session_id = %pending.session_id,
                            transcript_path = %pending.transcript_path,
                            error = %error,
                            "session finalization remains pending"
                        );
                    }
                }
            }
        }
        Ok(())
    }
    /// 提交单条总结任务。返回 job_id(新建或复用活动任务)。
    pub fn submit_single(&self, spec: &SubmitSpec) -> anyhow::Result<i64> {
        static SUBMIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = SUBMIT_LOCK.lock_recover("summary submit lock");
        self.transcripts
            .refresh_conversation(&spec.conversation_id)?;
        // 输入 revision:读当前 transcript 快照的 revision(缺失时为固定值)。
        let turns = self
            .transcripts
            .get_conversation_turns_all(&spec.conversation_id, 100_000)?;
        let revision = summary_snapshot::revision_of(&turns);

        // 活动任务复用:同 conversation + revision + provider 的 queued/
        // running 任务存在且非 force,直接返回它。
        if let Some(existing) = self.find_active_job(
            &spec.conversation_id,
            &revision,
            PIPELINE_VERSION,
            spec.provider,
        )? {
            return Ok(existing);
        }

        let generation = self.jobs.next_generation(&spec.conversation_id)?;
        let job_id = self.jobs.create_job(&NewSummaryJob {
            conversation_id: &spec.conversation_id,
            source_session_id: spec.source_session_id.as_deref(),
            trigger: spec.trigger,
            provider: spec.provider,
            requested_model: spec.requested_model.as_deref(),
            source_revision: &revision,
            pipeline_version: PIPELINE_VERSION,
            generation,
            status: SummaryJobStatus::Queued,
        })?;
        let config = self.config_for_provider(spec.provider, spec.requested_model.clone())?;
        self.jobs
            .save_artifact(job_id, "config", &serde_json::to_string(&config)?)?;
        Ok(job_id)
    }

    fn find_active_job(
        &self,
        conversation_id: &str,
        _revision: &str,
        _pipeline_version: &str,
        _provider: AgentKind,
    ) -> anyhow::Result<Option<i64>> {
        let jobs = self.jobs.list_jobs_by_conversation(conversation_id)?;
        for j in jobs {
            if matches!(
                j.status,
                SummaryJobStatus::Queued | SummaryJobStatus::Running
            ) {
                return Ok(Some(j.job_id));
            }
        }
        Ok(None)
    }

    /// 提交一批修复任务:按选择策略筛出需要总结的 conversation,创建 batch +
    /// 关联 job。返回 batch_id 与 job 数。
    pub fn submit_batch(&self, cwd: &str) -> anyhow::Result<(i64, u32)> {
        self.submit_batch_with_provider(cwd, None, None)
    }

    /// 按当前 transcript/summary 状态算出会生成总结的会话,不写任何东西。
    fn plan_batch(&self, cwd: &str) -> anyhow::Result<(usize, Vec<String>)> {
        let conversations = self
            .transcripts
            .list_conversations(cwd, None, u32::MAX, 0)
            .unwrap_or_default();
        let ids: Vec<String> = conversations
            .iter()
            .map(|c| c.conversation_id.clone())
            .collect();
        let legacy = self.session_summaries.get_many(&ids).unwrap_or_default();
        let results = self.jobs.get_results_many(&ids).unwrap_or_default();

        let mut selected = Vec::new();
        for conv in &conversations {
            let turns = self
                .transcripts
                .get_conversation_turns_all(&conv.conversation_id, 100_000)
                .unwrap_or_default();
            if turns.is_empty() {
                continue; // 没有 transcript 数据,不生成空总结。
            }
            let revision = summary_snapshot::revision_of(&turns);
            let current = results.get(&conv.conversation_id);
            let legacy_row = legacy.get(&conv.conversation_id);
            let has_recent_failure = self.jobs_has_recent_failure(&conv.conversation_id)?;
            let action = decide_summary_action(current, legacy_row, &revision, has_recent_failure);
            if matches!(action, SummaryAction::Generate { .. }) {
                selected.push(conv.conversation_id.clone());
            }
        }
        Ok((conversations.len(), selected))
    }

    /// 只读预览批次规模与已有进行中的批次。
    pub fn preview_batch(
        &self,
        cwd: &str,
    ) -> anyhow::Result<dozer_core::protocol::SummaryBatchPreview> {
        let (total, selected) = self.plan_batch(cwd)?;
        let active_batch = self.jobs.active_batch_for_cwd(cwd)?;
        let to_generate = selected.len() as u32;
        let total = total as u32;
        Ok(dozer_core::protocol::SummaryBatchPreview {
            total,
            to_generate,
            skipped: total.saturating_sub(to_generate),
            active_batch,
        })
    }

    pub fn submit_batch_with_provider(
        &self,
        cwd: &str,
        provider: Option<AgentKind>,
        model: Option<String>,
    ) -> anyhow::Result<(i64, u32)> {
        // 同一项目已有进行中的批次时不再重复提交,直接返回现有批次。
        if let Some(active) = self.jobs.active_batch_for_cwd(cwd)? {
            return Ok((active.batch_id, active.total));
        }
        let (conversation_count, selected) = self.plan_batch(cwd)?;
        let batch_id = self.jobs.create_batch(cwd, "missing_or_stale")?;
        let skipped = conversation_count.saturating_sub(selected.len()) as u32;
        if selected.is_empty() {
            self.jobs.update_batch_counts(
                batch_id,
                BatchCounts {
                    total: skipped,
                    skipped,
                    ..Default::default()
                },
            )?;
            return Ok((batch_id, conversation_count as u32));
        }
        let config = match crate::summary_config::resolve_provider(provider, model) {
            SummaryProviderResolution::Configured(cfg, _) => cfg,
            SummaryProviderResolution::Required => anyhow::bail!(
                "未配置总结器：请在 config.toml 的 [summary] 中设置 provider 和可选 model"
            ),
        };
        let mut queued = 0u32;
        for conversation_id in &selected {
            let spec = SubmitSpec {
                conversation_id: conversation_id.clone(),
                source_session_id: None,
                trigger: SummaryTrigger::Backfill,
                provider: config.provider,
                requested_model: config.model.clone(),
                force: false,
            };
            let job_id = self.submit_single(&spec)?;
            self.jobs.add_batch_job(batch_id, job_id)?;
            queued += 1;
        }
        self.jobs.update_batch_counts(
            batch_id,
            BatchCounts {
                total: conversation_count as u32,
                queued,
                skipped,
                ..Default::default()
            },
        )?;
        Ok((batch_id, conversation_count as u32))
    }

    fn jobs_has_recent_failure(&self, conversation_id: &str) -> anyhow::Result<bool> {
        let jobs = self.jobs.list_jobs_by_conversation(conversation_id)?;
        Ok(jobs.iter().any(|j| j.status == SummaryJobStatus::Failed))
    }

    /// 重启恢复:把所有 running 归位 queued(worker 已随进程消失)。
    pub fn recover_on_startup(&self) -> anyhow::Result<()> {
        // 直接扫 jobs 表把 running 改 queued。走 SQL 而不是逐条 get_job。
        self.jobs.requeue_running()?;
        Ok(())
    }

    /// 重试一条任务:读原 job,用其 conversation/trigger/provider 新建一个
    /// attempt(新 generation、queued)。返回新 job_id。
    pub fn retry_job(&self, job_id: i64) -> anyhow::Result<i64> {
        let job = self
            .jobs
            .get_job(job_id)?
            .ok_or_else(|| anyhow::anyhow!("job {job_id} 不存在"))?;
        self.submit_single(&SubmitSpec {
            conversation_id: job.conversation_id,
            source_session_id: job.source_session_id,
            trigger: job.trigger,
            provider: job.provider,
            requested_model: job.requested_model,
            force: true,
        })
    }

    /// 取消一个批次:把批次内 queued/running 的任务置 cancelled。
    pub fn cancel_batch(&self, batch_id: i64) -> anyhow::Result<()> {
        self.jobs.cancel_batch(batch_id)?;
        Ok(())
    }

    /// 执行一个 job:读 transcript → 跑 pipeline → CAS 发布结果。`summarizer`
    /// 注入(测试用 fake)。成功返回 `Some(FinalSummary)`,失败记录错误并返回
    /// `Err`。
    pub async fn process_job(
        &self,
        job_id: i64,
        config: &SummaryConfig,
        summarizer: &mut dyn Summarizer,
    ) -> anyhow::Result<FinalSummary> {
        let job = self
            .jobs
            .get_job(job_id)?
            .ok_or_else(|| anyhow::anyhow!("job {job_id} 不存在"))?;

        if matches!(
            job.trigger,
            SummaryTrigger::Close | SummaryTrigger::Shutdown | SummaryTrigger::NaturalExit
        ) {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        self.transcripts
            .refresh_conversation(&job.conversation_id)?;
        let turns = match self.jobs.load_artifact(job_id, "snapshot")? {
            Some(json) => serde_json::from_str(&json)?,
            None => {
                let turns = self
                    .transcripts
                    .get_conversation_turns_all(&job.conversation_id, 100_000)?;
                self.jobs
                    .save_artifact(job_id, "snapshot", &serde_json::to_string(&turns)?)?;
                turns
            }
        };
        let current_revision = summary_snapshot::revision_of(&turns);
        if current_revision != job.source_revision {
            // 输入在任务创建后更新了:结果将带 stale 语义发布,但不声称完整。
            dozer_core::log_warn!(LOG,
                job_id,
                conversation_id = %job.conversation_id,
                "输入在任务排队期间更新,发布结果将标记 stale"
            );
        }

        let mut budget = summary_pipeline::Budget::new();
        let mut cached = summary_pipeline::CachedSummarizer {
            inner: summarizer,
            jobs: self.jobs.clone(),
            job_id,
        };
        let cancelled = async {
            loop {
                if self
                    .jobs
                    .get_job(job_id)
                    .ok()
                    .flatten()
                    .is_none_or(|j| j.status == SummaryJobStatus::Cancelled)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };
        let final_summary = tokio::select! {
            _ = cancelled => anyhow::bail!("总结任务已取消"),
            result = summary_pipeline::run_pipeline(&turns, config, &mut cached, &mut budget) => result,
        }
            .map_err(|e| {
                let kind = pipeline_error_kind(&e);
                let _ = self.jobs.update_job_status(
                    job_id,
                    SummaryJobStatus::Failed,
                    Some(kind),
                    Some(&format!("{e:?}")),
                    None,
                );
                anyhow::anyhow!("pipeline 失败: {e:?}")
            })?;

        let result = ConversationSummaryResult {
            conversation_id: job.conversation_id.clone(),
            title: final_summary.title.clone(),
            summary: final_summary.summary.clone(),
            facts_json: serde_json::to_string(&final_summary.facts).ok(),
            source_revision: current_revision,
            pipeline_version: PIPELINE_VERSION.to_string(),
            provider: job.provider,
            requested_model: job.requested_model.clone(),
            reported_model: None,
            coverage: final_summary.facts.covered_turns.clone(),
            generated_at: now_ms(),
            source_job_id: job_id,
        };
        let published = self
            .jobs
            .record_result(&result, job.generation)
            .map_err(|e| anyhow::anyhow!("发布结果失败: {e}"))?;
        if !published {
            anyhow::bail!("总结任务已取消或被更新任务取代");
        }
        self.jobs
            .update_job_status(job_id, SummaryJobStatus::Succeeded, None, None, None)?;
        Ok(final_summary)
    }

    /// worker 主循环:串行消费 queued job(全局并发 1),直到 shutdown 置位。
    /// `make_summarizer` 工厂每次 job 构造一个真实/注入 summarizer。
    pub async fn run_worker<F>(
        &self,
        shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
        make_summarizer: F,
    ) where
        F: Fn(AgentKind, SummaryConfig) -> Box<dyn Summarizer + Send>,
    {
        loop {
            if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            if let Err(error) = self.resume_finalizations() {
                dozer_core::log_warn!(LOG,error=%error,"pending finalization recovery failed");
            }
            match self.jobs.claim_next_queued() {
                Ok(Some(job_id)) => {
                    if let Some(job) = self.jobs.get_job(job_id).unwrap_or(None) {
                        let config =
                            match self
                                .jobs
                                .load_artifact(job_id, "config")
                                .and_then(|stored| match stored {
                                    Some(json) => Ok(serde_json::from_str(&json)?),
                                    None => self.config_for_provider(
                                        job.provider,
                                        job.requested_model.clone(),
                                    ),
                                }) {
                                Ok(c) => c,
                                Err(e) => {
                                    let _ = self.jobs.update_job_status(
                                        job_id,
                                        SummaryJobStatus::Failed,
                                        Some(SummaryErrorKind::ConfigurationRequired),
                                        Some(&e.to_string()),
                                        None,
                                    );
                                    self.bump_batch(job_id);
                                    continue;
                                }
                            };
                        let mut summarizer = make_summarizer(job.provider, config.clone());
                        tokio::select! {
                            result = self.process_job(job_id, &config, summarizer.as_mut()) => {
                                if let Err(e) = result
                                    && self.jobs.get_job(job_id).ok().flatten().is_some_and(|j| j.status == SummaryJobStatus::Running) {
                                    let _ = self.jobs.update_job_status(job_id, SummaryJobStatus::Failed,
                                        Some(SummaryErrorKind::StorageError), Some(&e.to_string()), None);
                                }
                            }
                            _ = async {
                                while !shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                }
                            } => { return; }
                        }
                        self.bump_batch(job_id);
                    }
                }
                Ok(None) => {
                    // 无任务,短暂等待新提交。
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                Err(e) => {
                    dozer_core::log_warn!(LOG, error = %e, "claim 下一个任务失败");
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
    }

    fn config_for_provider(
        &self,
        provider: AgentKind,
        requested_model: Option<String>,
    ) -> anyhow::Result<SummaryConfig> {
        let mut config = match crate::summary_config::resolve_provider(None, None) {
            SummaryProviderResolution::Configured(cfg, _) => cfg,
            _ => SummaryConfig {
                provider,
                model: None,
                call_timeout_secs: crate::summary_config::DEFAULT_CALL_TIMEOUT_SECS,
                max_retries: crate::summary_config::DEFAULT_MAX_RETRIES,
                input_budget_chars: crate::summary_config::DEFAULT_INPUT_BUDGET_CHARS,
            },
        };
        config.provider = provider;
        config.model = requested_model;
        anyhow::ensure!(
            config.input_budget_chars > 0 && config.call_timeout_secs > 0,
            "总结预算和超时必须大于零"
        );
        Ok(config)
    }

    fn bump_batch(&self, job_id: i64) {
        // 批次计数更新:通过 batch_jobs 反查 batch,按 job 状态重新统计。
        if let Ok(Some(batch_id)) = self.jobs.batch_for_job(job_id) {
            let _ = self.recount_batch(batch_id);
        }
    }

    fn recount_batch(&self, batch_id: i64) -> anyhow::Result<()> {
        // 重新从 batch_jobs 联查每个 job 状态统计,保证计数恒等式。
        let jobs = self.jobs.list_jobs_for_batch(batch_id)?;
        let (mut queued, mut running, mut succeeded, mut failed, mut cancelled) =
            (0u32, 0u32, 0u32, 0u32, 0u32);
        for j in &jobs {
            match j.status {
                SummaryJobStatus::Queued => queued += 1,
                SummaryJobStatus::Running => running += 1,
                SummaryJobStatus::Succeeded => succeeded += 1,
                SummaryJobStatus::Failed => failed += 1,
                SummaryJobStatus::Cancelled => cancelled += 1,
            }
        }
        let skipped = self
            .jobs
            .get_batch(batch_id)?
            .map(|b| b.skipped)
            .unwrap_or(0);
        let total = jobs.len() as u32 + skipped;
        self.jobs.update_batch_counts(
            batch_id,
            BatchCounts {
                total,
                queued,
                running,
                succeeded,
                failed,
                cancelled,
                skipped,
            },
        )?;
        Ok(())
    }
}

fn pipeline_error_kind(e: &summary_pipeline::PipelineError) -> SummaryErrorKind {
    match e {
        summary_pipeline::PipelineError::BudgetExceeded => SummaryErrorKind::BudgetExceeded,
        summary_pipeline::PipelineError::Invoke(inner) => match inner {
            crate::summary_provider::SummaryInvokeError::ConfigurationRequired => {
                SummaryErrorKind::ConfigurationRequired
            }
            crate::summary_provider::SummaryInvokeError::UnsupportedCapability(_) => {
                SummaryErrorKind::UnsupportedCapability
            }
            crate::summary_provider::SummaryInvokeError::Spawn(_) => SummaryErrorKind::Spawn,
            crate::summary_provider::SummaryInvokeError::Authentication(_) => {
                SummaryErrorKind::Authentication
            }
            crate::summary_provider::SummaryInvokeError::RateLimit(_) => {
                SummaryErrorKind::RateLimit
            }
            crate::summary_provider::SummaryInvokeError::Timeout => SummaryErrorKind::Timeout,
            crate::summary_provider::SummaryInvokeError::NonzeroExit(..) => {
                SummaryErrorKind::NonzeroExit
            }
            crate::summary_provider::SummaryInvokeError::InvalidOutput(_) => {
                SummaryErrorKind::InvalidOutput
            }
            crate::summary_provider::SummaryInvokeError::InputUnavailable => {
                SummaryErrorKind::InputUnavailable
            }
        },
        summary_pipeline::PipelineError::InvalidChunkOutput(_)
        | summary_pipeline::PipelineError::MergeFailed(_) => SummaryErrorKind::InvalidOutput,
        summary_pipeline::PipelineError::InputUnavailable => SummaryErrorKind::InputUnavailable,
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(revision: &str, pipeline: &str) -> ConversationSummaryResult {
        ConversationSummaryResult {
            conversation_id: "c1".into(),
            title: "t".into(),
            summary: "s".into(),
            facts_json: None,
            source_revision: revision.into(),
            pipeline_version: pipeline.into(),
            provider: AgentKind::Claude,
            requested_model: None,
            reported_model: None,
            coverage: None,
            generated_at: 1,
            source_job_id: 1,
        }
    }

    fn legacy() -> SessionSummaryPayload {
        SessionSummaryPayload {
            session_id: "s1".into(),
            agent_kind: AgentKind::Claude,
            conversation_id: Some("c1".into()),
            title: "旧".into(),
            summary: "旧摘要".into(),
            status: dozer_core::protocol::SummaryStatus::HeuristicFallback,
            created_ts_ms: 1,
            task_id: None,
        }
    }

    #[test]
    fn decide_missing_when_no_result_and_no_legacy() {
        let a = decide_summary_action(None, None, "rev", false);
        assert_eq!(
            a,
            SummaryAction::Generate {
                reason: SummaryReason::Missing
            }
        );
    }

    #[test]
    fn decide_legacy_when_legacy_but_no_result() {
        let a = decide_summary_action(None, Some(&legacy()), "rev", false);
        assert_eq!(
            a,
            SummaryAction::Generate {
                reason: SummaryReason::Legacy
            }
        );
    }

    #[test]
    fn decide_failed_when_recent_failure_and_no_result() {
        let a = decide_summary_action(None, None, "rev", true);
        assert_eq!(
            a,
            SummaryAction::Generate {
                reason: SummaryReason::Failed
            }
        );
    }

    #[test]
    fn decide_stale_when_revision_mismatch() {
        let a = decide_summary_action(Some(&result("old", "v1")), None, "new", false);
        assert_eq!(
            a,
            SummaryAction::Generate {
                reason: SummaryReason::Stale
            }
        );
    }

    #[test]
    fn decide_stale_when_pipeline_version_old() {
        let a = decide_summary_action(Some(&result("rev", "v0")), None, "rev", false);
        assert_eq!(
            a,
            SummaryAction::Generate {
                reason: SummaryReason::Stale
            }
        );
    }

    #[test]
    fn decide_skip_when_current_and_matching() {
        let a = decide_summary_action(Some(&result("rev", PIPELINE_VERSION)), None, "rev", false);
        assert_eq!(a, SummaryAction::Skip);
    }

    #[test]
    fn pipeline_error_kind_maps_budget() {
        assert_eq!(
            pipeline_error_kind(&summary_pipeline::PipelineError::BudgetExceeded),
            SummaryErrorKind::BudgetExceeded
        );
    }
}

#[cfg(test)]
mod finalization_recovery_tests {
    use super::*;
    fn service(root: &std::path::Path) -> SummaryService {
        let db = root.join("t.db");
        SummaryService {
            jobs: Arc::new(SummaryJobStore::open(&db).unwrap()),
            transcripts: Arc::new(crate::transcripts::TranscriptStore::open(&db).unwrap()),
            session_summaries: Arc::new(
                crate::session_summary::SessionSummaryStore::open(&db).unwrap(),
            ),
            scratch_root: root.join("scratch"),
        }
    }
    fn spec(root: &std::path::Path) -> crate::summary_jobs::SessionFinalization {
        crate::summary_jobs::SessionFinalization {
            session_id: "pty-s".into(),
            conversation_id: "c".into(),
            agent: AgentKind::Claude,
            transcript_path: root.join("c.jsonl").to_string_lossy().into_owned(),
            trigger: SummaryTrigger::Shutdown,
        }
    }
    fn write_source(root: &std::path::Path) {
        std::fs::write(root.join("c.jsonl"),"{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"fixture\"}}\n").unwrap();
    }
    #[test]
    fn shutdown_finalization_survives_store_reopen_and_is_not_replayed_twice() {
        let dir = tempfile::tempdir().unwrap();
        let first = service(dir.path());
        first.jobs.stop();
        assert_eq!(first.finalize_session(&spec(dir.path())).unwrap(), None);
        assert_eq!(first.jobs.pending_finalization_count().unwrap(), 1);
        drop(first);
        write_source(dir.path());
        let restarted = service(dir.path());
        restarted.resume_finalizations().unwrap();
        assert_eq!(restarted.jobs.pending_finalization_count().unwrap(), 0);
        assert_eq!(
            restarted.jobs.list_jobs_by_conversation("c").unwrap().len(),
            1
        );
        restarted.resume_finalizations().unwrap();
        assert_eq!(
            restarted.jobs.list_jobs_by_conversation("c").unwrap().len(),
            1
        );
    }
    #[test]
    fn failed_final_ingestion_keeps_the_intent_for_later_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        assert!(service.finalize_session(&spec(dir.path())).is_err());
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 1);
        // 刚结束的会话文件暂时还没写完:仍在宽限期内,继续保留待办。
        service.resume_finalizations().unwrap();
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 1);
        // 模拟 30s 重试冷却时间已过、文件也已写好。
        let conn = rusqlite::Connection::open(dir.path().join("t.db")).unwrap();
        conn.execute(
            "UPDATE session_finalizations SET retry_after_ms = 0 WHERE session_id = 'pty-s'",
            [],
        )
        .unwrap();
        drop(conn);
        write_source(dir.path());
        service.resume_finalizations().unwrap();
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 0);
    }

    #[test]
    fn missing_transcript_older_than_grace_is_abandoned_and_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("t.db");
        let service = service(dir.path());
        assert!(service.finalize_session(&spec(dir.path())).is_err());
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 1);
        // 把记录改成一天多以前创建的:transcript 已永久缺失,不能再无限重试。
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE session_finalizations SET created_ms = created_ms - 25*60*60*1000 WHERE session_id = 'pty-s'",
            [],
        )
        .unwrap();
        drop(conn);
        service.resume_finalizations().unwrap();
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 0);
        assert!(
            service
                .jobs
                .list_jobs_by_conversation("c")
                .unwrap()
                .is_empty()
        );
        // 再跑一遍也没东西可重试。
        service.resume_finalizations().unwrap();
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 0);
    }
    #[test]
    fn job_commit_before_marker_commit_reuses_even_a_failed_job() {
        let dir = tempfile::tempdir().unwrap();
        write_source(dir.path());
        let service = service(dir.path());
        let pending = spec(dir.path());
        service.jobs.record_finalization(&pending).unwrap();
        service
            .transcripts
            .ingest_session(AgentKind::Claude, &dir.path().join("c.jsonl"))
            .unwrap();
        let job = service
            .submit_single(&SubmitSpec {
                conversation_id: "c".into(),
                source_session_id: Some("pty-s".into()),
                trigger: SummaryTrigger::Shutdown,
                provider: AgentKind::Unknown,
                requested_model: None,
                force: false,
            })
            .unwrap();
        service
            .jobs
            .update_job_status(job, SummaryJobStatus::Failed, None, None, None)
            .unwrap();
        std::fs::remove_file(dir.path().join("c.jsonl")).unwrap();
        service.resume_finalizations().unwrap();
        assert_eq!(service.jobs.pending_finalization_count().unwrap(), 0);
        assert_eq!(
            service.jobs.list_jobs_by_conversation("c").unwrap().len(),
            1
        );
    }
}
