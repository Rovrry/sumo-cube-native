//! Streaming L1–L3 AI solve coach dialog (`0ms` local report + async external LLM enrichment).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::analyzer::{
    analyze_solve_detailed, build_l1_l3_system_prompt, extract_streaming_coaching_preview,
    format_analysis_report_to_markdown, merge_external_llm_into_report, AiApiProtocol,
    AiSolveAnalysisReport, ExternalLlmMeta, ImpactLevel, PhaseRating, SolveAnalysisInput,
};
use sumo_core::{AppLocale, FaceColor};
use sumo_services::ai_gateway::{
    run_streaming_completion, validate_ai_endpoint_url, AiCancelHandle, AiCompletionResult,
    AiGatewayError, AiGatewayRequest, AiStreamEvent,
};
use sumo_services::secrets::SecretStore;

use crate::app_state::AppState;
use crate::runtime::shared_runtime;
use crate::ui::dialogs::{attach_dialog_toast_overlay, clear_box_children, show_toast, tr};

struct AiReportCtx {
    state: AppState,
    locale: AppLocale,
    dialog_toast_weak: glib::WeakRef<adw::ToastOverlay>,
    parent_toast_weak: glib::WeakRef<adw::ToastOverlay>,
    scramble: String,
    solution: String,
    base_report: AiSolveAnalysisReport,
    current_report: RefCell<AiSolveAnalysisReport>,
    stream_gen: Cell<u64>,
    cancel_handle: RefCell<Option<AiCancelHandle>>,

    start_ai_btn: gtk4::Button,
    cancel_ai_btn: gtk4::Button,
    streaming_card: gtk4::Box,
    spinner: gtk4::Spinner,
    stream_status_lbl: gtk4::Label,
    reasoning_expander: gtk4::Expander,
    reasoning_lbl: gtk4::Label,
    preview_lbl: gtk4::Label,
    report_box: gtk4::Box,
}

/// Opens the L1–L3 AI solve analysis modal dialog.
///
/// Immediately renders the deterministic `0ms` local L1–L3 report, and lets the user
/// trigger streaming external LLM coaching with live reasoning/preview updates and
/// cooperative cancellation on Cancel or dialog close.
pub fn open_ai_report_dialog(
    parent: &adw::ApplicationWindow,
    toast_overlay: &adw::ToastOverlay,
    state: AppState,
    input: SolveAnalysisInput,
) {
    let cfg = state.config();
    let locale = cfg.locale;
    let base_report = analyze_solve_detailed(&input);

    let dialog = adw::Dialog::new();
    dialog.set_title(tr(
        locale,
        "AI 复原深度复盘 (L1–L3)",
        "AI Solve Coach Report (L1–L3)",
    ));
    dialog.set_content_width(780);
    dialog.set_content_height(680);
    dialog.set_can_close(true);

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(true);

    let copy_md_btn = gtk4::Button::with_label(tr(locale, "复制 Markdown", "Copy Markdown"));
    copy_md_btn.add_css_class("sumo-btn-ghost");
    header.pack_start(&copy_md_btn);

    let cancel_ai_btn = gtk4::Button::with_label(sumo_core::t("common.cancel", locale));
    cancel_ai_btn.add_css_class("sumo-btn-danger");
    cancel_ai_btn.set_visible(false);
    header.pack_end(&cancel_ai_btn);

    let start_ai_btn =
        gtk4::Button::with_label(tr(locale, "AI 深度流式复盘", "AI Streaming Coach"));
    start_ai_btn.add_css_class("sumo-btn-primary");
    start_ai_btn.set_sensitive(cfg.ai.enabled);
    header.pack_end(&start_ai_btn);

    toolbar.add_top_bar(&header);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.add_css_class("sumo-canvas");
    scroll.set_hexpand(true);
    scroll.set_vexpand(true);
    scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(14);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    // Clear hint when external AI is disabled in Settings.
    if !cfg.ai.enabled {
        let hint_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        hint_card.add_css_class("sumo-card");

        let badge = gtk4::Label::new(Some(tr(locale, "离线模式", "Offline Mode")));
        badge.add_css_class("sumo-pill");
        badge.add_css_class("sumo-badge-warning");
        badge.set_valign(gtk4::Align::Center);
        hint_card.append(&badge);

        let hint_lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前展示本地 0ms L1–L3 确定性复盘。如需调用外部大模型流式点评，请前往「设置 → AI 复盘教练配置」启用并配置接口。",
            "Showing deterministic 0ms local L1–L3 analysis. Enable an external LLM in Settings -> AI Solve Coach for streaming coaching.",
        )));
        hint_lbl.add_css_class("sumo-secondary");
        hint_lbl.add_css_class("caption");
        hint_lbl.set_wrap(true);
        hint_lbl.set_xalign(0.0);
        hint_lbl.set_hexpand(true);
        hint_card.append(&hint_lbl);

        root.append(&hint_card);
    }

    // Streaming progress & live preview container (hidden until streaming starts or reasoning exists).
    let streaming_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    streaming_card.add_css_class("sumo-ai-streaming-card");
    streaming_card.set_visible(false);

    let status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let spinner = gtk4::Spinner::new();
    spinner.set_visible(false);
    status_row.append(&spinner);

    let stream_status_lbl = gtk4::Label::new(None);
    stream_status_lbl.add_css_class("heading");
    stream_status_lbl.set_xalign(0.0);
    stream_status_lbl.set_hexpand(true);
    stream_status_lbl.set_wrap(true);
    status_row.append(&stream_status_lbl);
    streaming_card.append(&status_row);

    let reasoning_expander = gtk4::Expander::new(Some(tr(
        locale,
        "思考链推理过程 (Reasoning)",
        "Model Reasoning Process",
    )));
    reasoning_expander.set_expanded(false);
    reasoning_expander.set_visible(false);

    let reasoning_scroll = gtk4::ScrolledWindow::new();
    reasoning_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    reasoning_scroll.set_min_content_height(80);
    reasoning_scroll.set_max_content_height(180);

    let reasoning_lbl = gtk4::Label::new(None);
    reasoning_lbl.add_css_class("sumo-muted");
    reasoning_lbl.add_css_class("caption");
    reasoning_lbl.set_wrap(true);
    reasoning_lbl.set_selectable(true);
    reasoning_lbl.set_xalign(0.0);
    reasoning_lbl.set_yalign(0.0);
    reasoning_scroll.set_child(Some(&reasoning_lbl));
    reasoning_expander.set_child(Some(&reasoning_scroll));
    streaming_card.append(&reasoning_expander);

    let preview_lbl = gtk4::Label::new(None);
    preview_lbl.add_css_class("sumo-secondary");
    preview_lbl.set_wrap(true);
    preview_lbl.set_selectable(true);
    preview_lbl.set_xalign(0.0);
    preview_lbl.set_visible(false);
    streaming_card.append(&preview_lbl);

    root.append(&streaming_card);

    let report_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.append(&report_box);

    scroll.set_child(Some(&root));
    toolbar.set_content(Some(&scroll));
    let dialog_toast_weak = attach_dialog_toast_overlay(&dialog, &toolbar);

    let ctx = Rc::new(AiReportCtx {
        state,
        locale,
        dialog_toast_weak,
        parent_toast_weak: toast_overlay.downgrade(),
        scramble: input.scramble,
        solution: input.solution,
        base_report: base_report.clone(),
        current_report: RefCell::new(base_report),
        stream_gen: Cell::new(0),
        cancel_handle: RefCell::new(None),
        start_ai_btn: start_ai_btn.clone(),
        cancel_ai_btn: cancel_ai_btn.clone(),
        streaming_card,
        spinner,
        stream_status_lbl,
        reasoning_expander,
        reasoning_lbl,
        preview_lbl,
        report_box,
    });

    render_report_sections(&ctx);

    {
        let ctx_w = Rc::downgrade(&ctx);
        copy_md_btn.connect_clicked(move |_| {
            let Some(c) = ctx_w.upgrade() else {
                return;
            };
            let md = format_analysis_report_to_markdown(&c.current_report.borrow());
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&md);
                show_toast(
                    &c.dialog_toast_weak,
                    tr(
                        c.locale,
                        "已复制 Markdown 复盘报告到剪贴板",
                        "Markdown report copied to clipboard",
                    ),
                );
            }
        });
    }

    {
        let ctx_w = Rc::downgrade(&ctx);
        start_ai_btn.connect_clicked(move |_| {
            if let Some(c) = ctx_w.upgrade() {
                start_streaming_analysis(&c);
            }
        });
    }

    {
        let ctx_w = Rc::downgrade(&ctx);
        cancel_ai_btn.connect_clicked(move |_| {
            if let Some(c) = ctx_w.upgrade() {
                cancel_streaming_analysis(&c, true);
            }
        });
    }

    {
        let keep = Rc::new(RefCell::new(Some(Rc::clone(&ctx))));
        dialog.connect_closed(move |_| {
            if let Some(c) = keep.borrow_mut().take() {
                cancel_streaming_analysis(&c, false);
            }
        });
    }

    dialog.present(Some(parent));
}

fn cancel_streaming_analysis(ctx: &Rc<AiReportCtx>, update_ui: bool) {
    let next_gen = ctx.stream_gen.get().wrapping_add(1);
    ctx.stream_gen.set(next_gen);
    if let Some(handle) = ctx.cancel_handle.borrow_mut().take() {
        handle.cancel();
    }
    if update_ui {
        ctx.spinner.stop();
        ctx.spinner.set_visible(false);
        ctx.cancel_ai_btn.set_visible(false);
        ctx.start_ai_btn
            .set_sensitive(ctx.state.config().ai.enabled);
        ctx.streaming_card.set_visible(true);
        ctx.preview_lbl.set_visible(false);
        ctx.stream_status_lbl.set_text(tr(
            ctx.locale,
            "已手动取消外部 AI 流式复盘（保留本地 L1–L3 报告）",
            "External AI streaming cancelled (local L1–L3 report preserved)",
        ));
    }
}

fn start_streaming_analysis(ctx: &Rc<AiReportCtx>) {
    if ctx.cancel_handle.borrow().is_some() {
        return;
    }

    let cfg = ctx.state.config();
    let locale = ctx.locale;
    if !cfg.ai.enabled {
        show_toast(
            &ctx.dialog_toast_weak,
            tr(
                locale,
                "请先在「设置 → AI 复盘教练配置」中开启外部大模型",
                "Enable external LLM in Settings -> AI Solve Coach first",
            ),
        );
        return;
    }

    let normalized_url = match validate_ai_endpoint_url(&cfg.ai.base_url) {
        Ok(u) => u,
        Err(err) => {
            show_toast(&ctx.dialog_toast_weak, &err.to_string());
            return;
        }
    };

    if cfg.ai.model.trim().is_empty() {
        show_toast(
            &ctx.dialog_toast_weak,
            tr(
                locale,
                "模型名称不能为空，请前往设置页填写或拉取模型",
                "Model name is empty. Configure it in Settings first.",
            ),
        );
        return;
    }

    let my_gen = ctx.stream_gen.get().wrapping_add(1);
    ctx.stream_gen.set(my_gen);

    let cancel = AiCancelHandle::new();
    *ctx.cancel_handle.borrow_mut() = Some(cancel.clone());

    ctx.start_ai_btn.set_sensitive(false);
    ctx.cancel_ai_btn.set_visible(true);
    ctx.cancel_ai_btn.set_sensitive(true);
    ctx.streaming_card.set_visible(true);
    ctx.spinner.set_visible(true);
    ctx.spinner.start();
    ctx.stream_status_lbl.set_text(tr(
        locale,
        "正在安全读取密钥并连接大模型流式网关...",
        "Loading credential securely and connecting to AI gateway...",
    ));
    ctx.reasoning_lbl.set_text("");
    ctx.reasoning_expander.set_visible(false);
    ctx.reasoning_expander.set_expanded(false);
    ctx.preview_lbl.set_text("");
    ctx.preview_lbl.set_visible(false);

    let secret_path = ctx
        .state
        .borrow()
        .config_path
        .with_file_name("ai-key.secret");
    let allow_insecure = cfg.ai.allow_insecure_key_fallback;
    let protocol = cfg.ai.protocol;
    let model = cfg.ai.model.clone();
    let thinking_depth = cfg.ai.thinking_depth;
    let system_prompt = build_l1_l3_system_prompt(locale);
    let user_prompt = ctx.base_report.llm_prompt_payload.clone();

    let (ev_tx, ev_rx) = async_channel::unbounded::<AiStreamEvent>();
    let (res_tx, res_rx) = async_channel::bounded::<Result<AiCompletionResult, AiGatewayError>>(1);
    let cancel_worker = cancel.clone();

    shared_runtime().spawn(async move {
        let store = SecretStore::new(secret_path);
        let api_key = match store.load_api_key(allow_insecure).await {
            Ok((Some(k), _)) => k,
            Ok((None, _)) if protocol == AiApiProtocol::Ollama => String::new(),
            Ok((None, _)) => {
                let msg = match locale {
                    AppLocale::ZhCn => {
                        "未检测到已保存的 API Key，请前往「设置 → AI 复盘教练配置」保存密钥"
                    }
                    AppLocale::EnUs => {
                        "No saved API Key found. Save your key in Settings -> AI Solve Coach first."
                    }
                };
                let _ = res_tx
                    .send(Err(AiGatewayError::MissingApiKey(msg.to_string())))
                    .await;
                return;
            }
            Err(err) if protocol == AiApiProtocol::Ollama => {
                let _ = err;
                String::new()
            }
            Err(err) => {
                let _ = res_tx
                    .send(Err(AiGatewayError::MissingApiKey(err.to_string())))
                    .await;
                return;
            }
        };

        if cancel_worker.is_cancelled() {
            let _ = res_tx.send(Err(AiGatewayError::Cancelled)).await;
            return;
        }

        let req = AiGatewayRequest {
            protocol,
            base_url: normalized_url,
            model,
            api_key,
            thinking_depth,
            system_prompt,
            user_prompt,
            max_tokens: 1200,
            timeout_ms: 0,
        };
        let result = run_streaming_completion(req, Some(ev_tx), cancel_worker).await;
        let _ = res_tx.send(result).await;
    });

    let ctx_w = Rc::downgrade(ctx);
    glib::spawn_future_local(async move {
        let mut reasoning_acc = String::new();
        let mut text_acc = String::new();

        while let Ok(ev) = ev_rx.recv().await {
            let Some(c) = ctx_w.upgrade() else {
                return;
            };
            if c.stream_gen.get() != my_gen || cancel.is_cancelled() {
                return;
            }

            match ev {
                AiStreamEvent::DeltaReasoning(chunk) => {
                    reasoning_acc.push_str(&chunk);
                    c.reasoning_expander.set_visible(true);
                    c.reasoning_lbl.set_text(&reasoning_acc);
                    c.stream_status_lbl.set_text(tr(
                        c.locale,
                        "模型深度思考中（可展开下方查看推理链）...",
                        "Model reasoning in progress (expand below to inspect)...",
                    ));
                }
                AiStreamEvent::DeltaText(chunk) => {
                    text_acc.push_str(&chunk);
                    let preview = extract_streaming_coaching_preview(&text_acc);
                    let formatted = format_streaming_preview(&preview, c.locale);
                    if !formatted.is_empty() {
                        c.preview_lbl.set_visible(true);
                        c.preview_lbl.set_text(&formatted);
                    }
                    c.stream_status_lbl.set_text(tr(
                        c.locale,
                        "正在流式生成 L1–L3 教练点评...",
                        "Streaming L1–L3 coaching insights...",
                    ));
                }
                AiStreamEvent::Done => {
                    c.stream_status_lbl.set_text(tr(
                        c.locale,
                        "流式输出完成，正在合并报告...",
                        "Stream complete, merging report...",
                    ));
                }
            }
        }

        let Ok(final_res) = res_rx.recv().await else {
            return;
        };
        let Some(c) = ctx_w.upgrade() else {
            return;
        };
        if c.stream_gen.get() != my_gen {
            return;
        }

        *c.cancel_handle.borrow_mut() = None;
        c.spinner.stop();
        c.spinner.set_visible(false);
        c.cancel_ai_btn.set_visible(false);
        c.start_ai_btn.set_sensitive(c.state.config().ai.enabled);

        match final_res {
            Ok(completion) => {
                let reasoning = completion.reasoning_content.or_else(|| {
                    let trimmed = reasoning_acc.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                let has_reasoning = reasoning.as_deref().is_some_and(|r| !r.trim().is_empty());
                if let Some(ref r) = reasoning {
                    c.reasoning_lbl.set_text(r);
                    c.reasoning_expander.set_visible(true);
                }

                let meta = ExternalLlmMeta {
                    protocol: completion.protocol,
                    model: completion.model.clone(),
                    latency_ms: completion.latency_ms,
                    thinking_depth: Some(completion.thinking_depth),
                    reasoning_content: reasoning,
                };
                let merged =
                    merge_external_llm_into_report(&c.base_report, &completion.content, meta);
                *c.current_report.borrow_mut() = merged;
                render_report_sections(&c);

                c.preview_lbl.set_visible(false);
                if !has_reasoning {
                    c.reasoning_expander.set_visible(false);
                }

                let status_msg = if c.locale == AppLocale::EnUs {
                    format!(
                        "AI analysis complete · {} · {} ms",
                        completion.model, completion.latency_ms
                    )
                } else {
                    format!(
                        "AI 深度复盘完成 · {} · {} ms",
                        completion.model, completion.latency_ms
                    )
                };
                c.stream_status_lbl.set_text(&status_msg);
                show_toast(&c.dialog_toast_weak, &status_msg);
                show_toast(&c.parent_toast_weak, &status_msg);
            }
            Err(AiGatewayError::Cancelled) => {
                c.preview_lbl.set_visible(false);
                c.stream_status_lbl.set_text(tr(
                    c.locale,
                    "已取消本次外部 AI 分析",
                    "External AI analysis cancelled",
                ));
            }
            Err(err) => {
                c.preview_lbl.set_visible(false);
                let msg = err.to_string();
                c.stream_status_lbl.set_text(&msg);
                show_toast(&c.dialog_toast_weak, &msg);
            }
        }
    });
}

fn format_streaming_preview(
    preview: &sumo_core::analyzer::StreamingCoachingPreview,
    locale: AppLocale,
) -> String {
    let mut parts = Vec::new();
    if let Some(l1) = &preview.l1 {
        parts.push(format!("L1: {l1}"));
    }
    if let Some(l2) = &preview.l2 {
        parts.push(format!("L2: {l2}"));
    }
    if let Some(l3) = &preview.l3 {
        parts.push(format!("L3: {l3}"));
    }
    if parts.is_empty() {
        if let Some(raw) = &preview.raw_fallback {
            let prefix = tr(locale, "实时输出：", "Live output: ");
            return format!("{prefix}{raw}");
        }
    }
    parts.join("\n")
}

fn render_report_sections(ctx: &Rc<AiReportCtx>) {
    clear_box_children(&ctx.report_box);
    let report = ctx.current_report.borrow().clone();
    let locale = ctx.locale;

    // 1. Overview Card
    let overview = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    overview.add_css_class("sumo-card");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(&report.solve_title));
    title_lbl.add_css_class("title-4");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_wrap(true);
    top_row.append(&title_lbl);

    let solved_pill = gtk4::Label::new(Some(if report.solved {
        tr(locale, "✓ 已复原", "✓ Solved")
    } else {
        tr(locale, "未完整复原", "Incomplete")
    }));
    solved_pill.add_css_class("sumo-pill");
    if report.solved {
        solved_pill.add_css_class("sumo-badge-success");
    } else {
        solved_pill.add_css_class("sumo-badge-warning");
    }
    top_row.append(&solved_pill);
    overview.append(&top_row);

    let meta_flow = gtk4::FlowBox::new();
    meta_flow.set_selection_mode(gtk4::SelectionMode::None);
    meta_flow.set_column_spacing(6);
    meta_flow.set_row_spacing(6);

    let time_pill = gtk4::Label::new(Some(&format!(
        "{:.2}s · {} STM",
        report.total_duration_ms as f64 / 1000.0,
        report.total_moves
    )));
    time_pill.add_css_class("sumo-pill");
    time_pill.add_css_class("sumo-pill-accent");
    meta_flow.insert(&time_pill, -1);

    if let Some(cross_color) = report.l1.detected_cross_color {
        let cross_lbl = if locale == AppLocale::EnUs {
            format!("Cross: {}", face_color_label(cross_color, locale))
        } else {
            format!("底十字：{}", face_color_label(cross_color, locale))
        };
        let cross_pill = gtk4::Label::new(Some(&cross_lbl));
        cross_pill.add_css_class("sumo-pill");
        meta_flow.insert(&cross_pill, -1);
    }

    let source_lbl = if report.llm_meta.used_external_llm {
        let model = report
            .llm_meta
            .model
            .as_deref()
            .unwrap_or(&report.llm_meta.provider_label);
        if let Some(lat) = report.llm_meta.latency_ms {
            format!("AI: {model} ({lat} ms)")
        } else {
            format!("AI: {model}")
        }
    } else {
        report.llm_meta.provider_label.clone()
    };
    let source_pill = gtk4::Label::new(Some(&source_lbl));
    source_pill.add_css_class("sumo-pill");
    if report.llm_meta.used_external_llm {
        source_pill.add_css_class("sumo-badge-success");
    }
    meta_flow.insert(&source_pill, -1);
    overview.append(&meta_flow);

    if !ctx.scramble.trim().is_empty() {
        let sc_lbl = gtk4::Label::new(Some(&format!(
            "{}: {}",
            tr(locale, "打乱", "Scramble"),
            ctx.scramble.trim()
        )));
        sc_lbl.add_css_class("sumo-formula-strip");
        sc_lbl.set_xalign(0.0);
        sc_lbl.set_wrap(true);
        sc_lbl.set_selectable(true);
        overview.append(&sc_lbl);
    }

    if !ctx.solution.trim().is_empty() {
        let sol_lbl = gtk4::Label::new(Some(&format!(
            "{}: {}",
            tr(locale, "复原", "Solution"),
            ctx.solution.trim()
        )));
        sol_lbl.add_css_class("sumo-formula-strip");
        sol_lbl.set_xalign(0.0);
        sol_lbl.set_wrap(true);
        sol_lbl.set_selectable(true);
        overview.append(&sol_lbl);
    }

    ctx.report_box.append(&overview);

    // 2. L1 Card: CFOP Phases & Observation Pauses
    let l1_card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    l1_card.add_css_class("sumo-card");

    let l1_title = gtk4::Label::new(Some(tr(
        locale,
        "L1 · 阶段拆解与观察停顿",
        "L1 · CFOP Phase Breakdown & Pauses",
    )));
    l1_title.add_css_class("title-4");
    l1_title.set_xalign(0.0);
    l1_card.append(&l1_title);

    let l1_summary_text = if locale == AppLocale::EnUs {
        format!(
            "Pause threshold: {} ms · {} pauses ({:.2}s, {}% of solve) · Longest: {:.2}s",
            report.l1.effective_pause_threshold_ms,
            report.l1.pause_count,
            report.l1.total_pause_ms as f64 / 1000.0,
            report.l1.pause_share_percent,
            report.l1.longest_pause_ms as f64 / 1000.0
        )
    } else {
        format!(
            "停顿阈值：{} ms · 停顿 {} 次（累计 {:.2}s，占比 {}%）· 最长 {:.2}s",
            report.l1.effective_pause_threshold_ms,
            report.l1.pause_count,
            report.l1.total_pause_ms as f64 / 1000.0,
            report.l1.pause_share_percent,
            report.l1.longest_pause_ms as f64 / 1000.0
        )
    };
    let l1_meta_lbl = gtk4::Label::new(Some(&l1_summary_text));
    l1_meta_lbl.add_css_class("sumo-secondary");
    l1_meta_lbl.add_css_class("caption");
    l1_meta_lbl.set_xalign(0.0);
    l1_meta_lbl.set_wrap(true);
    l1_card.append(&l1_meta_lbl);

    for phase in &report.l1.phases {
        let ph_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        ph_box.add_css_class("sumo-move-tile");

        let ph_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let ph_name = gtk4::Label::new(Some(&phase.label));
        ph_name.add_css_class("heading");
        ph_name.set_xalign(0.0);
        ph_name.set_hexpand(true);
        ph_hdr.append(&ph_name);

        let ph_stats = gtk4::Label::new(Some(&format_phase_stats_label(phase, locale)));
        ph_stats.add_css_class("caption");
        ph_stats.add_css_class("sumo-secondary");
        ph_hdr.append(&ph_stats);

        let rating_pill = gtk4::Label::new(Some(rating_label(phase.rating, locale)));
        rating_pill.add_css_class("sumo-pill");
        match phase.rating {
            PhaseRating::Excellent | PhaseRating::Skipped => {
                rating_pill.add_css_class("sumo-badge-success");
            }
            PhaseRating::Good => rating_pill.add_css_class("sumo-pill-accent"),
            PhaseRating::Slow => rating_pill.add_css_class("sumo-badge-warning"),
            PhaseRating::Bottleneck => rating_pill.add_css_class("sumo-badge-danger"),
        }
        ph_hdr.append(&rating_pill);
        ph_box.append(&ph_hdr);

        if !phase.moves.is_empty() {
            let moves_lbl = gtk4::Label::new(Some(&phase.moves.join(" ")));
            moves_lbl.add_css_class("sumo-formula-strip");
            moves_lbl.set_xalign(0.0);
            moves_lbl.set_wrap(true);
            moves_lbl.set_selectable(true);
            ph_box.append(&moves_lbl);
        }

        let note_lbl = gtk4::Label::new(Some(&phase.note));
        note_lbl.add_css_class("caption");
        note_lbl.add_css_class("sumo-muted");
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        ph_box.append(&note_lbl);

        l1_card.append(&ph_box);
    }

    if !report.l1.pause_events.is_empty() {
        let pause_items = report
            .l1
            .pause_events
            .iter()
            .take(8)
            .map(|e| {
                format!(
                    "#{} ({}) {}ms: {} -> {}",
                    e.move_index,
                    e.phase.as_upper(),
                    e.duration_ms,
                    e.before_move,
                    e.after_move
                )
            })
            .collect::<Vec<_>>()
            .join("  |  ");
        let pauses_lbl = gtk4::Label::new(Some(&pause_items));
        pauses_lbl.add_css_class("caption");
        pauses_lbl.add_css_class("sumo-muted");
        pauses_lbl.set_xalign(0.0);
        pauses_lbl.set_wrap(true);
        l1_card.append(&pauses_lbl);
    }

    if let Some(insight) = &report.l1.llm_insight {
        l1_card.append(&build_ai_insight_callout(
            tr(locale, "AI L1 阶段点评", "AI L1 Insight"),
            insight,
        ));
    }

    ctx.report_box.append(&l1_card);

    // 3. L2 Card: Execution Fluency & Mistakes
    let l2_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    l2_card.add_css_class("sumo-card");

    let l2_title = gtk4::Label::new(Some(tr(
        locale,
        "L2 · 手法连贯性与失误诊断",
        "L2 · Execution Fluency & Mistakes",
    )));
    l2_title.add_css_class("title-4");
    l2_title.set_xalign(0.0);
    l2_card.append(&l2_title);

    let l2_pills = gtk4::FlowBox::new();
    l2_pills.set_selection_mode(gtk4::SelectionMode::None);
    l2_pills.set_column_spacing(6);
    l2_pills.set_row_spacing(6);

    let fluency_pill = gtk4::Label::new(Some(&if locale == AppLocale::EnUs {
        format!("Fluency: {}/100", report.l2.fluency_score)
    } else {
        format!("连贯评分：{}/100", report.l2.fluency_score)
    }));
    fluency_pill.add_css_class("sumo-pill");
    fluency_pill.add_css_class("sumo-pill-accent");
    l2_pills.insert(&fluency_pill, -1);

    let tps_pill = gtk4::Label::new(Some(&if locale == AppLocale::EnUs {
        format!(
            "Overall {} TPS · Net {} TPS",
            report.l2.overall_tps, report.l2.execution_tps
        )
    } else {
        format!(
            "综合 {} TPS · 净手速 {} TPS",
            report.l2.overall_tps, report.l2.execution_tps
        )
    }));
    tps_pill.add_css_class("sumo-pill");
    l2_pills.insert(&tps_pill, -1);

    let err_pill = gtk4::Label::new(Some(&if locale == AppLocale::EnUs {
        format!(
            "Errors: {} (Backtrack {}, Unmerged {}, AUF {}) · Rotations {}",
            report.l2.total_error_count,
            report.l2.backtrack_count,
            report.l2.unmerged_same_face_count,
            report.l2.excessive_auf_count,
            report.l2.rotation_count
        )
    } else {
        format!(
            "失误 {} 次（回退 {} · 未合并 {} · AUF {}）· 换手 {} 次",
            report.l2.total_error_count,
            report.l2.backtrack_count,
            report.l2.unmerged_same_face_count,
            report.l2.excessive_auf_count,
            report.l2.rotation_count
        )
    }));
    err_pill.add_css_class("sumo-pill");
    if report.l2.total_error_count == 0 {
        err_pill.add_css_class("sumo-badge-success");
    } else {
        err_pill.add_css_class("sumo-badge-warning");
    }
    l2_pills.insert(&err_pill, -1);
    l2_card.append(&l2_pills);

    let stability_lbl = gtk4::Label::new(Some(&report.l2.tps_stability_label));
    stability_lbl.add_css_class("sumo-secondary");
    stability_lbl.add_css_class("caption");
    stability_lbl.set_xalign(0.0);
    l2_card.append(&stability_lbl);

    if !report.l2.error_details.is_empty() {
        let details = report.l2.error_details.join("；");
        let err_lbl = gtk4::Label::new(Some(&details));
        err_lbl.add_css_class("caption");
        err_lbl.add_css_class("sumo-muted");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        l2_card.append(&err_lbl);
    }

    if let Some(insight) = &report.l2.llm_insight {
        l2_card.append(&build_ai_insight_callout(
            tr(locale, "AI L2 手法点评", "AI L2 Insight"),
            insight,
        ));
    }

    ctx.report_box.append(&l2_card);

    // 4. L3 Card: Summary, Alternative Moves, Optimization Tips & Targeted Drills
    let l3_card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    l3_card.add_css_class("sumo-card");

    let l3_title = gtk4::Label::new(Some(tr(
        locale,
        "L3 · 教练总结、优化建议与专项训练",
        "L3 · Coaching Summary, Tips & Drills",
    )));
    l3_title.add_css_class("title-4");
    l3_title.set_xalign(0.0);
    l3_card.append(&l3_title);

    let summary_lbl = gtk4::Label::new(Some(&report.l3.summary));
    summary_lbl.set_xalign(0.0);
    summary_lbl.set_wrap(true);
    summary_lbl.set_selectable(true);
    l3_card.append(&summary_lbl);

    if let Some(alt) = &report.l3.alternative_solution {
        let alt_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        alt_box.add_css_class("sumo-ai-insight-card");

        let alt_hdr = gtk4::Label::new(Some(&format!(
            "{} · {}",
            tr(locale, "替代优化解法", "Alternative Solution"),
            alt.phase_label
        )));
        alt_hdr.add_css_class("heading");
        alt_hdr.set_xalign(0.0);
        alt_box.append(&alt_hdr);

        let moves_text = if alt.original_moves.trim().is_empty() {
            alt.suggested_moves.clone()
        } else {
            format!("{}  →  {}", alt.original_moves, alt.suggested_moves)
        };
        let alt_moves = gtk4::Label::new(Some(&moves_text));
        alt_moves.add_css_class("sumo-formula-strip");
        alt_moves.set_xalign(0.0);
        alt_moves.set_wrap(true);
        alt_moves.set_selectable(true);
        alt_box.append(&alt_moves);

        let alt_exp = gtk4::Label::new(Some(&alt.explanation));
        alt_exp.add_css_class("caption");
        alt_exp.add_css_class("sumo-secondary");
        alt_exp.set_xalign(0.0);
        alt_exp.set_wrap(true);
        alt_box.append(&alt_exp);

        l3_card.append(&alt_box);
    }

    if !report.l3.optimization_tips.is_empty() {
        let tips_hdr = gtk4::Label::new(Some(tr(locale, "优化要点", "Optimization Tips")));
        tips_hdr.add_css_class("sumo-section-title");
        tips_hdr.set_xalign(0.0);
        l3_card.append(&tips_hdr);

        for tip in &report.l3.optimization_tips {
            let row = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            row.add_css_class("sumo-move-tile");

            let r_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let imp = gtk4::Label::new(Some(impact_label(tip.impact, locale)));
            imp.add_css_class("sumo-pill");
            match tip.impact {
                ImpactLevel::High => imp.add_css_class("sumo-badge-danger"),
                ImpactLevel::Medium => imp.add_css_class("sumo-badge-warning"),
                ImpactLevel::Low => imp.add_css_class("sumo-badge-success"),
            }
            r_hdr.append(&imp);

            let t_lbl = gtk4::Label::new(Some(&tip.title));
            t_lbl.add_css_class("heading");
            t_lbl.set_xalign(0.0);
            t_lbl.set_wrap(true);
            t_lbl.set_hexpand(true);
            r_hdr.append(&t_lbl);
            row.append(&r_hdr);

            let d_lbl = gtk4::Label::new(Some(&tip.detail));
            d_lbl.add_css_class("sumo-secondary");
            d_lbl.add_css_class("caption");
            d_lbl.set_xalign(0.0);
            d_lbl.set_wrap(true);
            row.append(&d_lbl);

            l3_card.append(&row);
        }
    }

    if !report.l3.targeted_drills.is_empty() {
        let drills_hdr = gtk4::Label::new(Some(tr(locale, "针对性专项训练", "Targeted Drills")));
        drills_hdr.add_css_class("sumo-section-title");
        drills_hdr.set_xalign(0.0);
        l3_card.append(&drills_hdr);

        for drill in &report.l3.targeted_drills {
            let row = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
            row.add_css_class("sumo-move-tile");

            let d_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let mod_pill = gtk4::Label::new(Some(&drill.target_module));
            mod_pill.add_css_class("sumo-pill");
            mod_pill.add_css_class("sumo-pill-accent");
            d_hdr.append(&mod_pill);

            let d_title = gtk4::Label::new(Some(&drill.title));
            d_title.add_css_class("heading");
            d_title.set_xalign(0.0);
            d_title.set_wrap(true);
            d_title.set_hexpand(true);
            d_hdr.append(&d_title);
            row.append(&d_hdr);

            let d_goal = gtk4::Label::new(Some(&format!("{} → {}", drill.reason, drill.goal)));
            d_goal.add_css_class("sumo-secondary");
            d_goal.add_css_class("caption");
            d_goal.set_xalign(0.0);
            d_goal.set_wrap(true);
            row.append(&d_goal);

            l3_card.append(&row);
        }
    }

    ctx.report_box.append(&l3_card);
}

fn build_ai_insight_callout(title: &str, body: &str) -> gtk4::Box {
    let bx = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    bx.add_css_class("sumo-ai-insight-card");

    let hdr = gtk4::Label::new(Some(title));
    hdr.add_css_class("heading");
    hdr.set_xalign(0.0);
    bx.append(&hdr);

    let txt = gtk4::Label::new(Some(body));
    txt.set_xalign(0.0);
    txt.set_wrap(true);
    txt.set_selectable(true);
    bx.append(&txt);
    bx
}

/// Formats a single CFOP phase's duration, share, move count, and TPS for the report header.
pub fn format_phase_stats_label(
    phase: &sumo_core::analyzer::CfopPhaseBreakdown,
    locale: AppLocale,
) -> String {
    format!(
        "{:.2}s ({}%) · {} {} · {} TPS",
        phase.duration_ms as f64 / 1000.0,
        phase.share_percent,
        phase.move_count,
        tr(locale, "步", "moves"),
        phase.tps
    )
}

/// Localized face-color label aligned with `sumo-core`'s canonical orientation (`R` = Orange, `L` = Red).
pub const fn face_color_label(color: FaceColor, locale: AppLocale) -> &'static str {
    match (color, locale) {
        (FaceColor::U, AppLocale::ZhCn) => "黄面 (U)",
        (FaceColor::D, AppLocale::ZhCn) => "白面 (D)",
        (FaceColor::F, AppLocale::ZhCn) => "绿面 (F)",
        (FaceColor::B, AppLocale::ZhCn) => "蓝面 (B)",
        (FaceColor::R, AppLocale::ZhCn) => "橙面 (R)",
        (FaceColor::L, AppLocale::ZhCn) => "红面 (L)",
        (FaceColor::U, AppLocale::EnUs) => "Yellow (U)",
        (FaceColor::D, AppLocale::EnUs) => "White (D)",
        (FaceColor::F, AppLocale::EnUs) => "Green (F)",
        (FaceColor::B, AppLocale::EnUs) => "Blue (B)",
        (FaceColor::R, AppLocale::EnUs) => "Orange (R)",
        (FaceColor::L, AppLocale::EnUs) => "Red (L)",
    }
}

const fn rating_label(rating: PhaseRating, locale: AppLocale) -> &'static str {
    match (rating, locale) {
        (PhaseRating::Excellent, AppLocale::ZhCn) => "极佳",
        (PhaseRating::Excellent, AppLocale::EnUs) => "Excellent",
        (PhaseRating::Good, AppLocale::ZhCn) => "良好",
        (PhaseRating::Good, AppLocale::EnUs) => "Good",
        (PhaseRating::Slow, AppLocale::ZhCn) => "偏慢",
        (PhaseRating::Slow, AppLocale::EnUs) => "Slow",
        (PhaseRating::Bottleneck, AppLocale::ZhCn) => "瓶颈",
        (PhaseRating::Bottleneck, AppLocale::EnUs) => "Bottleneck",
        (PhaseRating::Skipped, AppLocale::ZhCn) => "跳步",
        (PhaseRating::Skipped, AppLocale::EnUs) => "Skipped",
    }
}

const fn impact_label(impact: ImpactLevel, locale: AppLocale) -> &'static str {
    match (impact, locale) {
        (ImpactLevel::High, AppLocale::ZhCn) => "高收益",
        (ImpactLevel::High, AppLocale::EnUs) => "High",
        (ImpactLevel::Medium, AppLocale::ZhCn) => "中收益",
        (ImpactLevel::Medium, AppLocale::EnUs) => "Medium",
        (ImpactLevel::Low, AppLocale::ZhCn) => "微调",
        (ImpactLevel::Low, AppLocale::EnUs) => "Low",
    }
}
