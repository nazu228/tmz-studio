//! The autopilot state machine (Phase 5 core).
//!
//! Design rules carried over from the legacy engine and the Phase 5 lab:
//! - observations may retry ([`EngineError::Transient`]); inputs never do;
//! - every input intent is saved before the input is sent, so a crash blocks
//!   an automatic replay and raises [`EngineError::Uncertain`] instead;
//! - references are proven by choosing a suggestion, never by trusting a
//!   displayed name or by pressing Tab;
//! - a field whose value already matches is skipped (a write costs ~50 ms);
//! - the final state is read back and compared with the legacy
//!   `verify_document` policy before success is reported.
//!
//! The engine is generic over [`Screen`]: the real implementation lives in
//! `uia_driver.rs`, while the tests below drive a deterministic fake.

use std::fmt;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::model::{
    Candidate, CellKey, EditTarget, EditorKind, EditorState, FormState, HeaderField, HeaderValues,
    RowState,
};
use crate::policy::{normalized_text, reference_choice_matches, reference_query, ExpectedDocument};
use crate::progress::{
    expected_digest, Progress, ProgressSink, ReferenceIntent, ReferenceStage,
};
use crate::verify::{canonical_date, quantity_text, verify_document};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavStep {
    Warehouse,
    Materials,
}

impl NavStep {
    pub fn key(self) -> &'static str {
        match self {
            NavStep::Warehouse => "warehouse",
            NavStep::Materials => "materials",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// The document/report cannot be executed at all.
    Policy(String),
    /// The user must look at 1C and act; the engine stopped safely.
    NeedsHelp(String),
    /// An input was sent but its result could not be confirmed. Replaying it
    /// is forbidden.
    Uncertain(String),
    /// A transient observation failure; only reads are retried.
    Transient(String),
}

impl EngineError {
    pub fn message(&self) -> &str {
        match self {
            EngineError::Policy(message)
            | EngineError::NeedsHelp(message)
            | EngineError::Uncertain(message)
            | EngineError::Transient(message) => message,
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            EngineError::Policy(_) => 2,
            EngineError::NeedsHelp(_) => 3,
            EngineError::Uncertain(_) => 4,
            EngineError::Transient(_) => 6,
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Policy(message) => write!(formatter, "Политика: {message}"),
            EngineError::NeedsHelp(message) => write!(formatter, "{message}"),
            EngineError::Uncertain(message) => write!(formatter, "Неопределённый результат: {message}"),
            EngineError::Transient(message) => write!(formatter, "Временная ошибка UIA: {message}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Everything the engine may do to 1C. Reads return `None` for "unread" or
/// "absent"; writes are single-shot and report an error instead of retrying.
pub trait Screen {
    fn guard(&mut self) -> Result<(), EngineError>;
    fn observe_form(&mut self) -> Result<Option<FormState>, EngineError>;
    /// Final read for verification. A virtualized table only exposes the
    /// visible window, so the driver scrolls through it and merges every
    /// row. Scrolling changes no document data and may be repeated.
    fn read_full_form(&mut self) -> Result<Option<FormState>, EngineError>;
    fn observe_header(&mut self) -> Result<Option<HeaderValues>, EngineError>;
    fn observe_row_count(&mut self) -> Result<Option<usize>, EngineError>;
    fn observe_cell(&mut self, row: usize, key: CellKey) -> Result<Option<String>, EngineError>;
    fn observe_editor(&mut self, target: EditTarget) -> Result<Option<EditorState>, EngineError>;
    fn observe_candidates(&mut self) -> Result<Vec<Candidate>, EngineError>;

    fn existing_document_open(&mut self) -> Result<bool, EngineError>;
    fn journal_ready(&mut self) -> Result<bool, EngineError>;
    fn materials_command_ready(&mut self) -> Result<bool, EngineError>;
    fn navigate(&mut self, step: NavStep) -> Result<(), EngineError>;
    fn click_create(&mut self) -> Result<(), EngineError>;

    fn write_header(&mut self, field: HeaderField, value: &str) -> Result<(), EngineError>;
    fn add_row(&mut self) -> Result<(), EngineError>;
    fn open_editor(&mut self, target: EditTarget) -> Result<EditorKind, EngineError>;
    fn replace_editor_text(&mut self, value: &str) -> Result<(), EngineError>;
    fn click_candidate(&mut self, candidate: &Candidate) -> Result<(), EngineError>;
    fn commit_editor(&mut self) -> Result<(), EngineError>;
    /// Last-row qty commit: click the header comment field instead of Tab.
    /// Live-proven trap: Tab after qty opens the «Счет учета» combo of the
    /// last row and the open editor pins the table (wheel and Ctrl+Home
    /// both die). The comment click commits the cell and leaves no editor.
    fn commit_via_comment(&mut self) -> Result<(), EngineError>;
    fn discard_editor(&mut self) -> Result<(), EngineError>;
    fn expand_editor(&mut self) -> Result<(), EngineError>;

    fn costs_open(&mut self) -> Result<bool, EngineError>;
    fn open_costs(&mut self) -> Result<(), EngineError>;
    fn observe_cost(&mut self, field: HeaderField) -> Result<Option<String>, EngineError>;
    fn wait_cost_schema(&mut self) -> Result<(), EngineError>;
    fn close_costs(&mut self) -> Result<(), EngineError>;
    fn observe_product(&mut self) -> Result<Option<String>, EngineError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub poll_ms: u64,
    pub form_ms: u64,
    pub journal_ms: u64,
    pub value_ms: u64,
    pub suggestion_ms: u64,
    /// Short inline probe for costs fields before falling back to the F4
    /// picker. The picker fields (group/article) never show inline rows,
    /// so waiting the full suggestion window only wastes time.
    pub costs_inline_ms: u64,
    pub close_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            poll_ms: 25,
            form_ms: 6000,
            journal_ms: 6000,
            value_ms: 6000,
            suggestion_ms: 8000,
            costs_inline_ms: 400,
            close_ms: 5000,
        }
    }
}

/// Operator controls shared between the desktop shell and one engine run.
/// The engine checks them between rows/stages: the row in flight is never
/// interrupted mid-input, the document is left as-is for manual inspection.
#[derive(Debug, Default)]
pub struct RunControl {
    /// Stop after the current row/stage.
    pub cancel: std::sync::atomic::AtomicBool,
    /// Block before the next row/stage until `paused` is cleared.
    pub paused: std::sync::atomic::AtomicBool,
    /// Step mode: block before every row until `advance` is set.
    pub step: std::sync::atomic::AtomicBool,
    /// One-shot "next step" pulse, consumed by the engine.
    pub advance: std::sync::atomic::AtomicBool,
}

pub type ControlFlag = std::sync::Arc<RunControl>;

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub limits: Limits,
    /// Refuse to finish a document without analytics. When the expected
    /// costs are complete the dialog is always filled; this flag only turns
    /// an incomplete set into a hard policy error.
    pub require_costs: bool,
    /// Shared operator controls; `None` forbids pause/step/stop (CLI runs).
    pub control: Option<ControlFlag>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            require_costs: false,
            control: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunReport {
    pub form_id: Vec<i32>,
    pub written: Vec<String>,
    pub skipped: Vec<String>,
    pub rows: usize,
    pub costs: &'static str,
    pub verify: Value,
    pub elapsed_ms: f64,
}

impl RunReport {
    pub fn to_json(&self) -> Value {
        json!({
            "success": true,
            "form_id": self.form_id,
            "written": self.written,
            "skipped": self.skipped,
            "rows": self.rows,
            "costs": self.costs,
            "verify": self.verify,
            "elapsed_ms": (self.elapsed_ms * 100.0).round() / 100.0,
        })
    }
}

fn timings_enabled() -> bool {
    std::env::var_os("TMZ_TIMINGS").is_some()
}

fn log_timing(label: &str, started: Instant) {
    if timings_enabled() {
        eprintln!(
            "[timing] {label}: {:.0} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}

/// Operator stop requested from the desktop shell. Checked before inputs
/// only; a row in flight is never interrupted mid-input.
fn stop_error(label: &str) -> EngineError {
    EngineError::NeedsHelp(format!(
        "Остановлено оператором {label}. Документ не сохранён; проверьте форму в 1С."
    ))
}

const CONTROL_POLL: Duration = Duration::from_millis(100);

pub struct Engine<S: Screen> {
    screen: S,
    expected: ExpectedDocument,
    digest: String,
    progress: Progress,
    sink: Option<ProgressSink>,
    options: RunOptions,
    control: Option<ControlFlag>,
    owned_form: Option<Vec<i32>>,
    written: Vec<String>,
    skipped: Vec<String>,
}

impl<S: Screen> Engine<S> {
    pub fn new(
        screen: S,
        expected: ExpectedDocument,
        progress: Progress,
        sink: Option<ProgressSink>,
    ) -> Result<Self, EngineError> {
        Self::with_options(screen, expected, progress, sink, RunOptions::default())
    }

    pub fn with_options(
        screen: S,
        expected: ExpectedDocument,
        mut progress: Progress,
        sink: Option<ProgressSink>,
        options: RunOptions,
    ) -> Result<Self, EngineError> {
        let digest = expected_digest(&expected);
        if !progress.expected_digest.is_empty() && progress.expected_digest != digest {
            return Err(EngineError::NeedsHelp(
                "Нельзя сменить данные частично заполненного документа".into(),
            ));
        }
        if progress.expected_digest.is_empty() && progress_has_intents(&progress) {
            return Err(EngineError::NeedsHelp(
                "Журнал содержит намерения без отпечатка документа. Автоматический запуск запрещён."
                    .into(),
            ));
        }
        progress.expected_digest = digest.clone();
        let owned_form = progress.form_id.clone();
        let control = options.control.clone();
        Ok(Self {
            screen,
            expected,
            digest,
            progress,
            sink,
            options,
            control,
            owned_form,
            written: Vec::new(),
            skipped: Vec::new(),
        })
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    fn ensure_not_cancelled(&self, label: &str) -> Result<(), EngineError> {
        if self
            .control
            .as_ref()
            .is_some_and(|control| control.cancel.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Err(stop_error(label));
        }
        Ok(())
    }

    /// Pause/step gate. `step_break` is true only between material rows:
    /// stage transitions always run to completion once started.
    fn operator_checkpoint(&mut self, label: &str, step_break: bool) -> Result<(), EngineError> {
        loop {
            self.ensure_not_cancelled(label)?;
            let paused = self
                .control
                .as_ref()
                .is_some_and(|control| control.paused.load(std::sync::atomic::Ordering::SeqCst));
            if !paused {
                break;
            }
            std::thread::sleep(CONTROL_POLL);
        }
        if step_break
            && self
                .control
                .as_ref()
                .is_some_and(|control| control.step.load(std::sync::atomic::Ordering::SeqCst))
        {
            loop {
                self.ensure_not_cancelled(label)?;
                let advanced = self.control.as_ref().is_some_and(|control| {
                    control.advance.swap(false, std::sync::atomic::Ordering::SeqCst)
                });
                if advanced {
                    break;
                }
                std::thread::sleep(CONTROL_POLL);
            }
        }
        Ok(())
    }

    pub fn run(&mut self) -> Result<RunReport, EngineError> {
        let started = Instant::now();
        if self.options.require_costs && !self.expected.fields.costs_complete() {
            return Err(EngineError::Policy(
                "Не заполнены поля аналитики: счёт затрат, группа, статья, подразделение".into(),
            ));
        }

        let step = Instant::now();
        self.operator_checkpoint("перед подготовкой формы", false)?;
        let form = self.prepare()?;
        log_timing("prepare", step);
        let step = Instant::now();
        self.operator_checkpoint("перед шапкой", false)?;
        self.fill_header(&form)?;
        log_timing("fill_header", step);
        let step = Instant::now();
        self.operator_checkpoint("перед аналитикой", false)?;
        self.fill_costs()?;
        log_timing("fill_costs", step);
        let step = Instant::now();
        self.operator_checkpoint("перед строками", false)?;
        self.fill_rows()?;
        log_timing("fill_rows", step);

        let step = Instant::now();
        self.operator_checkpoint("перед сверкой", false)?;
        let form = self.capture()?;
        log_timing("capture", step);
        if self.owned_form.as_ref() != Some(&form.id) {
            return Err(EngineError::NeedsHelp(
                "Форма изменилась во время сверки. Сессия не будет менять другой документ.".into(),
            ));
        }
        let step = Instant::now();
        let verify = self.verify_form(&form)?;
        log_timing("verify", step);
        if !verify.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return Err(EngineError::NeedsHelp(format!(
                "Документ не подтверждён: {}",
                summarize_failures(&verify)
            )));
        }
        let costs = if self.expected.fields.costs_complete() {
            "filled"
        } else {
            "missing"
        };
        Ok(RunReport {
            form_id: form.id,
            written: self.written.clone(),
            skipped: self.skipped.clone(),
            rows: form.rows.len(),
            costs,
            verify,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    /// Navigate/create and adopt the form without filling anything. Used by
    /// the supervised probe (`run --stop-after-create`) and by `run`.
    pub fn prepare(&mut self) -> Result<FormState, EngineError> {
        let step = Instant::now();
        self.guard()?;
        log_timing("prepare.guard", step);
        let step = Instant::now();
        let form = self.ensure_form()?;
        log_timing("prepare.ensure_form", step);
        let step = Instant::now();
        self.adopt_form(&form)?;
        log_timing("prepare.adopt_form", step);
        Ok(form)
    }

    fn guard(&mut self) -> Result<(), EngineError> {
        self.screen.guard()
    }

    /// Retry a transient observation (the 1C provider drops a subtree for a
    /// moment); never used for inputs. Non-transient errors stop the engine.
    fn observe<T>(
        &mut self,
        mut read: impl FnMut(&mut S) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        for attempt in 0..3 {
            match read(&mut self.screen) {
                Ok(value) => return Ok(value),
                Err(EngineError::Transient(_)) if attempt < 2 => {
                    std::thread::sleep(Duration::from_millis(self.options.limits.poll_ms));
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("observation retries return on the last attempt")
    }

    fn save(&mut self) -> Result<(), EngineError> {
        if let Some(sink) = self.sink.as_mut() {
            sink(&self.progress).map_err(|error| {
                EngineError::NeedsHelp(format!("Журнал задания не сохранён: {error}"))
            })?;
        }
        Ok(())
    }

    /// Retry an observation until `ready`; transient UIA errors are retried,
    /// every other error stops the engine. Never used around an input.
    fn wait_until<T>(
        &mut self,
        timeout_ms: u64,
        timeout_message: &str,
        mut read: impl FnMut(&mut S) -> Result<T, EngineError>,
        ready: impl Fn(&T) -> bool,
    ) -> Result<T, EngineError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut transient = String::new();
        loop {
            match read(&mut self.screen) {
                Ok(value) => {
                    if ready(&value) {
                        return Ok(value);
                    }
                    transient.clear();
                }
                Err(EngineError::Transient(message)) => transient = message,
                Err(other) => return Err(other),
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(self.options.limits.poll_ms));
        }
        let mut message = timeout_message.to_string();
        if !transient.is_empty() {
            message.push_str(&format!(" (интерфейс 1С временно недоступен: {transient})"));
        }
        Err(EngineError::NeedsHelp(message))
    }

    fn capture(&mut self) -> Result<FormState, EngineError> {
        let form = self.wait_until(
            self.options.limits.value_ms,
            "Форма создания не читается после заполнения",
            |screen| screen.read_full_form(),
            |form| form.is_some(),
        )?;
        form.ok_or_else(|| EngineError::NeedsHelp("Форма создания не читается".into()))
    }

    fn ensure_form(&mut self) -> Result<FormState, EngineError> {
        if let Some(form) = self.observe(|screen| screen.observe_form())? {
            return Ok(form);
        }
        if self.owned_form.is_some() {
            return Err(EngineError::NeedsHelp(
                "Форма создания закрыта или недоступна. Сессия не создаёт второй документ.".into(),
            ));
        }
        self.open_journal()?;
        if self.progress.creation_intent {
            return Err(EngineError::Uncertain(
                "Результат создания документа неизвестен. Повторное нажатие «Создать» запрещено; проверьте открытую форму в 1С."
                    .into(),
            ));
        }
        self.progress.creation_intent = true;
        self.save()?;
        self.screen.click_create()?;
        let form = match self.wait_until(
            self.options.limits.form_ms,
            "1С не открыла форму создания за отведённое время",
            |screen| screen.observe_form(),
            |form| form.is_some(),
        ) {
            Ok(form) => form,
            Err(EngineError::NeedsHelp(message)) => {
                return Err(EngineError::Uncertain(format!(
                    "{message}. Повторное создание запрещено; проверьте окно 1С."
                )))
            }
            Err(other) => return Err(other),
        };
        form.ok_or_else(|| EngineError::NeedsHelp("Форма создания не открылась".into()))
    }

    fn open_journal(&mut self) -> Result<(), EngineError> {
        if self.observe(|screen| screen.existing_document_open())? {
            return Err(EngineError::NeedsHelp(
                "Открыт существующий документ расхода материалов. Сначала проверьте его состояние и журнал задания."
                    .into(),
            ));
        }
        if self.observe(|screen| screen.journal_ready())? {
            return Ok(());
        }
        if !self.observe(|screen| screen.materials_command_ready())?
            && !self.progress.navigation_intents.contains(NavStep::Warehouse.key())
        {
            self.progress
                .navigation_intents
                .insert(NavStep::Warehouse.key().into());
            self.save()?;
            self.screen.navigate(NavStep::Warehouse)?;
            self.wait_until(
                self.options.limits.value_ms,
                "Не появился переход «Расход материалов» после шага «Склад»",
                |screen| screen.materials_command_ready(),
                |ready| *ready,
            )?;
        }
        if self.observe(|screen| screen.journal_ready())? {
            return Ok(());
        }
        if self
            .progress
            .navigation_intents
            .contains(NavStep::Materials.key())
        {
            return Err(EngineError::NeedsHelp(
                "Неизвестен результат открытия списка. Повторное нажатие запрещено; откройте список в 1С и перепроверьте."
                    .into(),
            ));
        }
        self.progress
            .navigation_intents
            .insert(NavStep::Materials.key().into());
        self.save()?;
        self.screen.navigate(NavStep::Materials)?;
        self.wait_until(
            self.options.limits.journal_ms,
            "Список «Расход материалов (Требования-накладные)» не открылся",
            |screen| screen.journal_ready(),
            |ready| *ready,
        )?;
        Ok(())
    }

    fn adopt_form(&mut self, form: &FormState) -> Result<(), EngineError> {
        if let Some(owned) = &self.owned_form {
            if owned != &form.id {
                return Err(EngineError::NeedsHelp(
                    "Открыт другой документ. Сессия не будет менять его.".into(),
                ));
            }
        }
        if self.owned_form.is_none() && !form.rows.is_empty() {
            return Err(EngineError::NeedsHelp(
                "Начальная форма не пуста. Существующий документ не будет перезаписан.".into(),
            ));
        }
        let number = form.header.number.as_ref().ok_or_else(|| {
            EngineError::NeedsHelp("Номер новой формы не прочитан; запись запрещена".into())
        })?;
        if !normalized_text(number).is_empty() {
            return Err(EngineError::NeedsHelp(
                "У документа уже есть номер. Откройте чистую форму создания.".into(),
            ));
        }
        if self.owned_form.is_none() {
            self.owned_form = Some(form.id.clone());
            self.progress.form_id = Some(form.id.clone());
            self.save()?;
        }
        Ok(())
    }

    fn fill_header(&mut self, form: &FormState) -> Result<(), EngineError> {
        let mut header = form.header.clone();
        for field in HeaderField::CORE {
            let step = field.step();
            let want = self.expected.fields.get(field.key()).to_string();
            if want.is_empty() {
                return Err(EngineError::Policy(format!(
                    "Не заполнено: {}",
                    field.label()
                )));
            }
            self.guard()?;
            let current = header.get(field).flatten().ok_or_else(|| {
                EngineError::NeedsHelp(format!("Значение не прочитано; запись запрещена: {step}"))
            })?;
            if header_same(field, &current, &want) {
                self.progress.fill_intents.insert(step.clone(), want.clone());
                if field.is_reference() && !self.progress.resolved_references.contains(&step) {
                    header.set(
                        field,
                        Some(self.resolve_reference(EditTarget::Header(field), &step, &want)?),
                    );
                    self.written.push(step.clone());
                } else {
                    self.skipped.push(step.clone());
                }
                self.save()?;
                continue;
            }
            if self.progress.attempted(&step) {
                return Err(EngineError::NeedsHelp(format!(
                    "Значение после предыдущего ввода не совпало: {step}. Исправьте его в 1С; повторная запись поверх ручных изменений запрещена."
                )));
            }
            self.progress.fill_intents.insert(step.clone(), want.clone());
            self.save()?;
            if field.is_reference() {
                header.set(
                    field,
                    Some(self.resolve_reference(EditTarget::Header(field), &step, &want)?),
                );
            } else {
                self.screen.write_header(field, &want)?;
                let actual = self.wait_target_value(EditTarget::Header(field), &want)?;
                header.set(field, Some(actual));
                self.written.push(step);
            }
        }
        Ok(())
    }

    fn fill_costs(&mut self) -> Result<(), EngineError> {
        if !self.expected.fields.costs_complete() {
            return Ok(());
        }
        if self.progress.costs_close_pending {
            return Err(EngineError::NeedsHelp(
                "Результат закрытия аналитики неизвестен. Проверьте документ в 1С; повторный OK запрещён.".into(),
            ));
        }
        let timing_opened = Instant::now();
        if self.screen.costs_open()? {
            if self.progress.costs_open_pending {
                self.progress.costs_open_pending = false;
                self.save()?;
            }
        } else {
            if self.progress.costs_open_pending {
                return Err(EngineError::NeedsHelp(
                    "Результат открытия аналитики неизвестен. Проверьте документ в 1С; повторное открытие запрещено.".into(),
                ));
            }
            self.progress.costs_open_pending = true;
            self.save()?;
            if let Err(error) = self.screen.open_costs() {
                // Absence of the dialog after the action is an observed
                // fact, not an unknown outcome: allow a clean retry.
                self.progress.costs_open_pending = false;
                self.save()?;
                return Err(error);
            }
            self.progress.costs_open_pending = false;
            self.save()?;
        }
        log_timing("fill_costs.open", timing_opened);

        for field in [
            HeaderField::Debit,
            HeaderField::Department,
            HeaderField::Group,
            HeaderField::Article,
        ] {
            let timing_field = Instant::now();
            let step = format!("cost.{}", field.key());
            let value = self.expected.fields.get(field.key()).to_string();
            let current = self.screen.observe_cost(field)?;
            if current
                .as_deref()
                .is_some_and(|text| reference_choice_matches(text, &value))
            {
                self.progress.fill_intents.insert(step.clone(), value);
                self.progress.resolved_references.insert(step.clone());
                self.save()?;
                self.skipped.push(step);
                log_timing(&format!("cost.{}", field.key()), timing_field);
                continue;
            }
            if self.progress.attempted(&step)
                && !self.progress.reference_intents.contains_key(&step)
            {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(format!(
                    "Значение аналитики после предыдущего ввода не совпало: {step}. Исправьте его в 1С; повторная запись запрещена."
                )));
            }
            self.progress.fill_intents.insert(step.clone(), value.clone());
            self.save()?;
            self.resolve_reference(EditTarget::Costs(field), &step, &value)?;
            if field == HeaderField::Debit {
                let timing_schema = Instant::now();
                self.screen.wait_cost_schema()?;
                log_timing("cost.schema", timing_schema);
            }
            self.written.push(step);
            log_timing(&format!("cost.{}", field.key()), timing_field);
        }

        if let Some(product) = self.screen.observe_product()? {
            if !normalized_text(&product).is_empty() {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(
                    "Поле «Продукция» должно быть пустым; автоматическая запись запрещена.".into(),
                ));
            }
        }

        self.progress.costs_close_pending = true;
        self.save()?;
        let timing_close = Instant::now();
        self.screen.close_costs()?;
        log_timing("fill_costs.close", timing_close);
        self.progress.costs_close_pending = false;
        self.progress.costs_open_pending = false;
        self.save()?;
        Ok(())
    }

    fn fill_rows(&mut self) -> Result<(), EngineError> {
        let items = self.expected.items.clone();
        for (index, item) in items.iter().enumerate() {
            self.operator_checkpoint(&format!("перед строкой {}", index + 1), true)?;
            let row_started = Instant::now();
            self.guard()?;
            let step = Instant::now();
            self.ensure_row(index)?;
            let ensure_ms = step.elapsed().as_secs_f64() * 1000.0;
            let step = Instant::now();
            self.fill_name(index, item)?;
            let name_ms = step.elapsed().as_secs_f64() * 1000.0;
            let step = Instant::now();
            self.fill_qty(index, item)?;
            let qty_ms = step.elapsed().as_secs_f64() * 1000.0;
            // The next "Добавить" click commits the qty (1C auto-commits on
            // focus loss). The LAST row must NOT Tab: Tab opens the account
            // combo of that row and the editor pins the table, killing the
            // scroll for the final read. Clicking the comment field commits
            // the cell and leaves no open editor.
            if index + 1 == items.len() {
                self.screen.commit_via_comment()?;
            }
            if timings_enabled() {
                eprintln!(
                    "[timing] row.{index}: ensure={ensure_ms:.0} ms name={name_ms:.0} ms qty={qty_ms:.0} ms total={:.0} ms",
                    row_started.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        Ok(())
    }

    fn ensure_row(&mut self, index: usize) -> Result<(), EngineError> {
        let count = self
            .observe(|screen| screen.observe_row_count())?
            .ok_or_else(|| {
                EngineError::NeedsHelp("Не прочитан счётчик строк материалов".into())
            })?;
        if count > self.expected.items.len() || count < index {
            return Err(EngineError::NeedsHelp(
                "Состав строк изменён. Нужна ручная проверка документа.".into(),
            ));
        }
        if count > index {
            return Ok(());
        }
        if self.progress.add_intents.contains(&index) {
            return Err(EngineError::NeedsHelp(format!(
                "Не подтверждено добавление строки {}. Повторное нажатие запрещено; проверьте таблицу в 1С.",
                index + 1
            )));
        }
        self.progress.add_intents.insert(index);
        self.save()?;
        self.screen.add_row()?;
        match self.wait_until(
            self.options.limits.value_ms,
            &format!("Не подтверждено добавление строки {}", index + 1),
            |screen| screen.observe_row_count(),
            |count| *count == Some(index + 1),
        ) {
            Ok(_) => Ok(()),
            Err(EngineError::NeedsHelp(message)) => Err(EngineError::Uncertain(format!(
                "{message}. Повторное нажатие «Добавить» запрещено; проверьте таблицу в 1С."
            ))),
            Err(other) => Err(other),
        }
    }

    fn fill_name(
        &mut self,
        row: usize,
        item: &crate::policy::ExpectedItem,
    ) -> Result<(), EngineError> {
        let step = CellKey::Name.step(row);
        let stage = self.progress.reference_stage(&step);
        // Virtualized table: the cell may be scrolled off-screen. An already
        // resolved reference was verified in a previous run — skip without
        // re-reading the invisible cell.
        let current = match self.observe(|screen| screen.observe_cell(row, CellKey::Name))? {
            Some(value) => value,
            None if self.progress.resolved_references.contains(&step)
                || matches!(stage, Some(ReferenceStage::Selected)) =>
            {
                self.progress.fill_intents.insert(step.clone(), item.name.clone());
                self.skipped.push(step);
                self.save()?;
                return Ok(());
            }
            None => {
                return Err(EngineError::NeedsHelp(format!(
                    "Строка {} не видна в таблице; прокрутите к ней в 1С",
                    row + 1
                )))
            }
        };
        if name_same(&current, &item.name) {
            let selected = stage == Some(ReferenceStage::Selected);
            if !self.progress.resolved_references.contains(&step) && !selected {
                return Err(EngineError::NeedsHelp(format!(
                    "Имеющееся название не доказывает уникальность номенклатуры: {step}. Требуется проверить точное соответствие в 1С."
                )));
            }
            self.progress.fill_intents.insert(step.clone(), item.name.clone());
            if selected {
                self.progress.resolved_references.insert(step.clone());
            }
            self.skipped.push(step.clone());
            self.save()?;
            return Ok(());
        }
        if !normalized_text(&current).is_empty() && !self.progress.attempted(&step) {
            return Err(EngineError::NeedsHelp(
                "В ячейке уже другая номенклатура; ручные данные сохранены".into(),
            ));
        }
        if self.progress.attempted(&step) && stage.is_none() {
            return Err(EngineError::NeedsHelp(format!(
                "Неизвестен результат ввода номенклатуры; повтор запрещён: {step}"
            )));
        }
        if matches!(stage, Some(ReferenceStage::Selecting | ReferenceStage::Selected)) {
            return Err(EngineError::Uncertain(format!(
                "Неизвестен результат выбора номенклатуры; повторное нажатие запрещено: {step}"
            )));
        }
        if stage.is_none() {
            self.progress.fill_intents.insert(step.clone(), item.name.clone());
            self.save()?;
        }
        let actual = self.resolve_reference(
            EditTarget::Cell {
                row,
                key: CellKey::Name,
            },
            &step,
            &item.name,
        )?;
        if !name_same(&actual, &item.name) {
            return Err(EngineError::NeedsHelp(format!(
                "После выбора 1С не подтвердила название номенклатуры: {step}"
            )));
        }
        self.written.push(step);
        Ok(())
    }

    fn fill_qty(
        &mut self,
        row: usize,
        item: &crate::policy::ExpectedItem,
    ) -> Result<(), EngineError> {
        let step = CellKey::Qty.step(row);
        // Virtualized table: a confirmed qty was verified in a previous run;
        // skip without re-reading the invisible cell.
        let current = match self.observe(|screen| screen.observe_cell(row, CellKey::Qty))? {
            Some(value) => value,
            None if self.progress.confirmed_qty.contains(&step) => {
                self.progress.fill_intents.insert(step.clone(), item.qty.clone());
                self.skipped.push(step);
                self.save()?;
                return Ok(());
            }
            None => {
                return Err(EngineError::NeedsHelp(format!(
                    "Строка {} не видна в таблице; прокрутите к ней в 1С",
                    row + 1
                )))
            }
        };
        if qty_same(&current, &item.qty) {
            self.progress.fill_intents.insert(step.clone(), item.qty.clone());
            self.progress.confirmed_qty.insert(step.clone());
            self.skipped.push(step.clone());
            self.save()?;
            return Ok(());
        }
        if self.progress.attempted(&step) {
            return Err(EngineError::NeedsHelp(format!(
                "Значение после предыдущего ввода не совпало: {step}. Исправьте его в 1С; повторная запись поверх ручных изменений запрещена."
            )));
        }
        self.progress.fill_intents.insert(step.clone(), item.qty.clone());
        self.save()?;
        let kind = self.screen.open_editor(EditTarget::Cell {
            row,
            key: CellKey::Qty,
        })?;
        if !matches!(kind, EditorKind::ComboBox | EditorKind::Edit) {
            let discarded = self.screen.discard_editor().is_ok();
            if discarded {
                self.progress.fill_intents.remove(&step);
                self.save()?;
            }
            return Err(EngineError::NeedsHelp(format!(
                "Количество не раскрыло редактируемый редактор: {step}"
            )));
        }
        self.screen
            .replace_editor_text(&item.qty.replace('.', ","))?;
        // No Tab commit: the value auto-commits when focus moves away —
        // the next "Добавить" click (or the final focus_comment) commits
        // the cell. Tab after qty moves focus to the next cell and makes
        // "Добавить" silently drop the first click (live-proven).
        let actual = self.wait_target_value(
            EditTarget::Cell {
                row,
                key: CellKey::Qty,
            },
            &item.qty,
        )?;
        let _ = actual;
        self.progress.confirmed_qty.insert(step.clone());
        self.save()?;
        self.written.push(step);
        Ok(())
    }

    fn observe_cell(&mut self, row: usize, key: CellKey) -> Result<String, EngineError> {
        self.observe(|screen| screen.observe_cell(row, key))?
            .ok_or_else(|| {
                EngineError::NeedsHelp(format!(
                    "Не найдена конкретная ячейка строки {}: {}",
                    row + 1,
                    key.label()
                ))
            })
    }

    /// Type the reference query once, choose the exact suggestion by clicking
    /// it, then read the committed value back. Resume states are guarded:
    /// `Typed` may continue only in the same open editor with the same text;
    /// `Selecting`/`Selected` never replay the click.
    fn resolve_reference(
        &mut self,
        target: EditTarget,
        step: &str,
        value: &str,
    ) -> Result<String, EngineError> {
        let query = reference_query(value, None).map_err(EngineError::Policy)?;
        // 1C list search treats a double quote as an exact-phrase delimiter,
        // so a material name like `Кран 1-1/4" РВ-РВ` matches nothing while
        // the quote is in the search box. The typed query drops the quote;
        // the row is still matched and clicked by the full value below.
        let query = query.replace('"', "");
        let mut resume = false;
        if let Some(intent) = self.progress.reference_intents.get(step).cloned() {
            if intent.query != query && intent.stage != ReferenceStage::Selected {
                // A corrected report value may replace our OWN uncommitted
                // query. Proof: either a focused editor holds exactly the
                // typed text, or (1C closed the editor) the cell itself still
                // shows it verbatim — clicking the cell reopens the editor
                // with that text and replace_editor_text types over it.
                let editor = self.observe(|screen| screen.observe_editor(target))?;
                let mut holds_own = editor.as_ref().is_some_and(|editor| {
                    editor.focused
                        && editor.value.as_deref().map(normalized_text).as_deref()
                            == Some(normalized_text(&intent.query).as_str())
                });
                if let (EditTarget::Cell { row, key }, false) = (&target, holds_own) {
                    // The cell either still shows our text verbatim, or 1C
                    // discarded the unresolved query and it reads empty —
                    // both prove no foreign value was committed.
                    holds_own = match self
                        .observe(|screen| screen.observe_cell(*row, *key))?
                        .as_deref()
                        .map(normalized_text)
                    {
                        Some(value) => {
                            value == normalized_text(&intent.query) || value.is_empty()
                        }
                        None => false,
                    };
                }
                if !holds_own {
                    return Err(EngineError::NeedsHelp(format!(
                        "Поисковое имя отличается от проверенного: {step}"
                    )));
                }
                // Fall through to the fresh-typing block: replace_editor_text
                // selects all and types the corrected query over our text.
            } else {
                match intent.stage {
                ReferenceStage::Typing => {
                    if let Some(editor) =
                        self.observe(|screen| screen.observe_editor(target))?
                    {
                        let text = editor.value.as_deref().map(normalized_text).unwrap_or_default();
                        if !text.is_empty() || !editor.focused {
                            let _ = self.screen.discard_editor();
                            return Err(EngineError::NeedsHelp(format!(
                                "Результат ввода ссылки неизвестен: {step}. Проверьте поле в 1С."
                            )));
                        }
                        resume = true;
                    }
                }
                ReferenceStage::Typed => {
                    let editor = self.observe(|screen| screen.observe_editor(target))?;
                    let matches = editor.as_ref().is_some_and(|editor| {
                        editor.focused
                            && editor.value.as_deref().map(normalized_text).as_deref()
                                == Some(query.as_str())
                    });
                    if !matches {
                        return Err(EngineError::NeedsHelp(format!(
                            "Результат ввода ссылки неизвестен: {step}. Проверьте поле в 1С."
                        )));
                    }
                    resume = true;
                }
                ReferenceStage::Selecting => {
                    return Err(EngineError::Uncertain(format!(
                        "Неизвестен результат выбора ссылки; повторное нажатие запрещено: {step}"
                    )))
                }
                ReferenceStage::Selected => {
                    return Err(EngineError::NeedsHelp(format!(
                        "Ссылка уже была выбрана, но значение не совпало: {step}"
                    )))
                }
            }
            }
        }

        if !resume {
            self.progress.reference_intents.insert(
                step.into(),
                ReferenceIntent {
                    query: query.clone(),
                    stage: ReferenceStage::Typing,
                },
            );
            self.save()?;
            let kind = self.screen.open_editor(target)?;
            if kind != EditorKind::ComboBox {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(format!(
                    "Ссылочное поле не раскрыло ComboBox-редактор: {step}"
                )));
            }
            self.screen.replace_editor_text(&query)?;
            if let Some(intent) = self.progress.reference_intents.get_mut(step) {
                intent.stage = ReferenceStage::Typed;
            }
            self.save()?;
        }

        let inline_ms = match target {
            EditTarget::Costs(_) => self.options.limits.costs_inline_ms,
            _ => self.options.limits.suggestion_ms,
        };
        if self.wait_candidate(step, value, inline_ms)?.is_none() {
            let _ = self.screen.expand_editor();
            if self.wait_candidate(step, value, self.options.limits.suggestion_ms)?.is_none() {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(format!(
                    "Не найдена единственная подсказка: {step} → {value}"
                )));
            }
        }
        // A suggestion list may rebuild between observation and activation.
        // Re-read once; only the same single ready replacement may be clicked.
        let fresh = self.matching_candidates(value)?;
        if fresh.len() > 1 {
            let _ = self.screen.discard_editor();
            return Err(EngineError::NeedsHelp(format!(
                "Неоднозначная подсказка {value}"
            )));
        }
        if fresh.is_empty() {
            let _ = self.screen.discard_editor();
            return Err(EngineError::NeedsHelp(format!(
                "Подсказка исчезла до нажатия: {step} → {value}"
            )));
        }
        if let Some(intent) = self.progress.reference_intents.get_mut(step) {
            intent.stage = ReferenceStage::Selecting;
        }
        self.save()?;
        self.screen.click_candidate(&fresh[0])?;
        // The suggestion click commits the value in 1C. A single read-back
        // poll replaces the former dropdown-close wait, editor-choice wait
        // and separate target-value wait (each was a full polling loop).
        self.screen.commit_editor()?;
        let actual = self.wait_target_value(target, value)?;
        if let Some(intent) = self.progress.reference_intents.get_mut(step) {
            intent.stage = ReferenceStage::Selected;
        }
        self.progress.resolved_references.insert(step.into());
        self.save()?;
        Ok(actual)
    }

    fn matching_candidates(&mut self, value: &str) -> Result<Vec<Candidate>, EngineError> {
        Ok(self
            .observe(|screen| screen.observe_candidates())?
            .into_iter()
            .filter(|candidate| reference_choice_matches(&candidate.name, value))
            .collect())
    }

    /// Wait for exactly one matching suggestion. Returns `None` on timeout;
    /// an ambiguity is a hard stop (never pick "the first" silently).
    fn wait_candidate(
        &mut self,
        step: &str,
        value: &str,
        timeout_ms: u64,
    ) -> Result<Option<Candidate>, EngineError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let matching = match self.matching_candidates(value) {
                Ok(matching) => matching,
                Err(EngineError::Transient(_)) => Vec::new(),
                Err(other) => return Err(other),
            };
            if matching.len() > 1 {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(format!(
                    "Неоднозначная подсказка {value} ({step})"
                )));
            }
            if !matching.is_empty() {
                // 1C re-sorts the suggestion list while the query is being
                // processed. Read twice to confirm the match is stable.
                std::thread::sleep(Duration::from_millis(150));
                let stable = match self.matching_candidates(value) {
                    Ok(stable) => stable,
                    Err(EngineError::Transient(_)) => Vec::new(),
                    Err(other) => return Err(other),
                };
                if stable.len() == 1 {
                    return Ok(stable.into_iter().next());
                }
                if stable.len() > 1 {
                    let _ = self.screen.discard_editor();
                    return Err(EngineError::NeedsHelp(format!(
                        "Неоднозначная подсказка {value} ({step})"
                    )));
                }
                // List changed between reads; keep polling until it settles.
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(self.options.limits.poll_ms));
        }
    }

    fn wait_target_value(
        &mut self,
        target: EditTarget,
        value: &str,
    ) -> Result<String, EngineError> {
        let step = target.step();
        let deadline = Instant::now() + Duration::from_millis(self.options.limits.value_ms);
        let mut last: Option<String> = None;
        let mut transient = String::new();
        loop {
            let observed = match self.observe_target(target) {
                Ok(observed) => {
                    transient.clear();
                    observed
                }
                Err(EngineError::Transient(message)) => {
                    transient = message;
                    None
                }
                Err(other) => return Err(other),
            };
            if let Some(actual) = observed {
                if target_same(target, &actual, value) {
                    return Ok(actual);
                }
                last = Some(actual);
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(self.options.limits.poll_ms));
        }
        let mut message = format!(
            "1С не подтвердила введённое значение: {step}; прочитано {:?}",
            last
        );
        if !transient.is_empty() {
            message.push_str(&format!(" (интерфейс 1С временно недоступен: {transient})"));
        }
        Err(EngineError::NeedsHelp(message))
    }

    /// After clicking the exact suggestion, the editor must already hold the
    /// full reference value. Poll the editor (or the committed cell) before
    /// sending the single commit key; a highlight alone is not a reference.
    fn wait_editor_choice(
        &mut self,
        target: EditTarget,
        value: &str,
    ) -> Result<(), EngineError> {
        let step = target.step();
        let deadline = Instant::now() + Duration::from_millis(self.options.limits.value_ms);
        loop {
            let editor_matches = match self.screen.observe_editor(target) {
                Ok(Some(state)) => state
                    .value
                    .as_deref()
                    .map(|actual| target_same(target, actual, value))
                    .unwrap_or(false),
                Ok(None) => false,
                Err(EngineError::Transient(_)) => false,
                Err(other) => return Err(other),
            };
            if editor_matches {
                return Ok(());
            }
            let cell_matches = match self.observe_target(target) {
                Ok(Some(actual)) => target_same(target, &actual, value),
                Ok(None) => false,
                Err(EngineError::Transient(_)) => false,
                Err(other) => return Err(other),
            };
            if cell_matches {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = self.screen.discard_editor();
                return Err(EngineError::NeedsHelp(format!(
                    "После выбора 1С не подтвердила полное значение ссылки: {step}"
                )));
            }
            std::thread::sleep(Duration::from_millis(self.options.limits.poll_ms));
        }
    }

    fn observe_target(&mut self, target: EditTarget) -> Result<Option<String>, EngineError> {
        match target {
            EditTarget::Header(field) => {
                let header = self.screen.observe_header()?;
                Ok(header.and_then(|header| header.get(field)).flatten())
            }
            EditTarget::Cell { row, key } => self.screen.observe_cell(row, key),
            EditTarget::Costs(field) => self.screen.observe_cost(field),
        }
    }

    fn verify_form(&mut self, form: &FormState) -> Result<Value, EngineError> {
        let actual = actual_json(form);
        verify_document(&self.expected.core_json(), &actual, &["unit"], &[])
            .map_err(EngineError::Policy)
    }
}

fn progress_has_intents(progress: &Progress) -> bool {
    progress.creation_intent
        || !progress.fill_intents.is_empty()
        || !progress.add_intents.is_empty()
        || !progress.reference_intents.is_empty()
        || !progress.resolved_references.is_empty()
        || !progress.confirmed_qty.is_empty()
        || !progress.navigation_intents.is_empty()
        || progress.costs_open_pending
        || progress.costs_close_pending
        || progress.form_id.is_some()
}

fn header_same(field: HeaderField, actual: &str, want: &str) -> bool {
    if field == HeaderField::Date {
        return canonical_date(&Value::String(actual.into()))
            == canonical_date(&Value::String(want.into()));
    }
    if field.is_reference() {
        return reference_choice_matches(actual, want);
    }
    normalized_text(actual) == normalized_text(want)
}

fn name_same(actual: &str, want: &str) -> bool {
    reference_choice_matches(actual, want)
}

fn qty_same(actual: &str, want: &str) -> bool {
    match (quantity_text(actual), quantity_text(want)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn target_same(target: EditTarget, actual: &str, want: &str) -> bool {
    match target {
        EditTarget::Header(field) => header_same(field, actual, want),
        EditTarget::Costs(_) => reference_choice_matches(actual, want),
        EditTarget::Cell { key, .. } => match key {
            CellKey::Name => name_same(actual, want),
            CellKey::Qty => qty_same(actual, want),
            CellKey::Unit | CellKey::Account => normalized_text(actual) == normalized_text(want),
        },
    }
}

fn actual_json(form: &FormState) -> Value {
    let mut fields = Map::new();
    for field in HeaderField::CORE {
        let value = form
            .header
            .get(field)
            .flatten()
            .map(Value::String)
            .unwrap_or(Value::Null);
        fields.insert(field.key().into(), value);
    }
    fields.insert(
        "number".into(),
        form.header
            .number
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    let items: Vec<Value> = form
        .rows
        .iter()
        .map(|row: &RowState| {
            let mut item = Map::new();
            for key in [CellKey::Name, CellKey::Qty, CellKey::Unit, CellKey::Account] {
                item.insert(
                    key.key().into(),
                    row.get(key).map(Value::String).unwrap_or(Value::Null),
                );
            }
            Value::Object(item)
        })
        .collect();
    json!({ "fields": fields, "items": items })
}

fn summarize_failures(report: &Value) -> String {
    let checks = report
        .get("checks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let failures: Vec<String> = checks
        .iter()
        .filter(|check| check.get("status").and_then(Value::as_str) != Some("ok"))
        .take(6)
        .map(|check| {
            format!(
                "{} ({})",
                check
                    .get("field")
                    .and_then(Value::as_str)
                    .unwrap_or("поле"),
                check
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            )
        })
        .collect();
    if failures.is_empty() {
        "нет данных сверки".into()
    } else {
        failures.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ExpectedDocument;
    use crate::progress::Progress;
    use serde_json::json;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    #[derive(Clone, Debug)]
    struct FakeEditor {
        target: EditTarget,
        kind: EditorKind,
        value: String,
        focused: bool,
        candidates: Vec<Candidate>,
    }

    #[derive(Default)]
    struct FakeData {
        log: Vec<String>,
        form: Option<FormState>,
        journal: bool,
        materials_command: bool,
        existing_document: bool,
        guard_ok: bool,
        add_row_works: bool,
        write_header_works: bool,
        qty_edit: bool,
        suggestions: BTreeMap<String, Vec<String>>,
        editor: Option<FakeEditor>,
        next_form_id: Vec<i32>,
        form_transient: usize,
        row_count_transient: usize,
        costs: BTreeMap<HeaderField, String>,
        costs_open: bool,
    }

    impl FakeData {
        fn healthy() -> Self {
            Self {
                guard_ok: true,
                add_row_works: true,
                write_header_works: true,
                next_form_id: vec![7, 7],
                ..Default::default()
            }
        }
    }

    #[derive(Clone)]
    struct FakeScreen {
        data: Rc<RefCell<FakeData>>,
    }

    impl FakeScreen {
        fn log(&self, event: impl Into<String>) {
            self.data.borrow_mut().log.push(event.into());
        }

        fn commit_active_editor(&mut self) {
            let mut data = self.data.borrow_mut();
            if let Some(editor) = data.editor.take() {
                if let EditTarget::Cell {
                    row,
                    key: CellKey::Qty,
                } = editor.target
                {
                    if let Some(form) = data.form.as_mut() {
                        if let Some(row) = form.rows.get_mut(row) {
                            row.qty = Some(editor.value.clone());
                        }
                    }
                }
            }
        }
    }

    fn empty_row() -> RowState {
        RowState {
            name: Some(String::new()),
            qty: Some(String::new()),
            unit: Some(String::new()),
            account: Some(String::new()),
        }
    }

    fn empty_form() -> FormState {
        FormState {
            id: vec![7, 7],
            header: HeaderValues {
                number: Some(String::new()),
                date: Some("24.11.2026".into()),
                warehouse: Some(String::new()),
                purpose: Some(String::new()),
                comment: Some(String::new()),
            },
            rows: Vec::new(),
        }
    }

    impl Screen for FakeScreen {
        fn guard(&mut self) -> Result<(), EngineError> {
            self.log("guard");
            if self.data.borrow().guard_ok {
                Ok(())
            } else {
                Err(EngineError::NeedsHelp("Окно потеряло фокус".into()))
            }
        }

        fn observe_form(&mut self) -> Result<Option<FormState>, EngineError> {
            self.log("observe_form");
            if self.data.borrow().form_transient > 0 {
                self.data.borrow_mut().form_transient -= 1;
                return Err(EngineError::Transient("subtree temporarily empty".into()));
            }
            Ok(self.data.borrow().form.clone())
        }

        fn observe_header(&mut self) -> Result<Option<HeaderValues>, EngineError> {
            self.log("observe_header");
            Ok(self.data.borrow().form.as_ref().map(|form| form.header.clone()))
        }

        fn read_full_form(&mut self) -> Result<Option<FormState>, EngineError> {
            self.log("read_full_form");
            Ok(self.data.borrow().form.clone())
        }

        fn observe_row_count(&mut self) -> Result<Option<usize>, EngineError> {
            self.log("observe_row_count");
            if self.data.borrow().row_count_transient > 0 {
                self.data.borrow_mut().row_count_transient -= 1;
                return Err(EngineError::Transient("row counter temporarily empty".into()));
            }
            Ok(self
                .data
                .borrow()
                .form
                .as_ref()
                .map(|form| form.rows.len()))
        }

        fn observe_cell(&mut self, row: usize, key: CellKey) -> Result<Option<String>, EngineError> {
            self.log(format!("observe_cell:{row}:{}", key.key()));
            let data = self.data.borrow();
            // 1C auto-commits a qty cell on focus loss, so an open qty editor
            // IS the cell value. A name editor's text is just a search query,
            // NOT the committed reference — never leak it into the check.
            if key == CellKey::Qty {
                if let Some(editor) = &data.editor {
                    if let EditTarget::Cell {
                        row: editor_row,
                        key: CellKey::Qty,
                    } = editor.target
                    {
                        if editor_row == row {
                            return Ok(Some(editor.value.clone()));
                        }
                    }
                }
            }
            Ok(data
                .form
                .as_ref()
                .and_then(|form| form.rows.get(row))
                .map(|row| row.get(key))
                .unwrap_or(None))
        }

        fn observe_editor(
            &mut self,
            target: EditTarget,
        ) -> Result<Option<EditorState>, EngineError> {
            self.log(format!("observe_editor:{}", target.step()));
            Ok(self
                .data
                .borrow()
                .editor
                .as_ref()
                .filter(|editor| editor.target == target)
                .map(|editor| EditorState {
                    kind: editor.kind,
                    value: Some(editor.value.clone()),
                    rect: [0, 0, 100, 20],
                    focused: editor.focused,
                }))
        }

        fn observe_candidates(&mut self) -> Result<Vec<Candidate>, EngineError> {
            self.log("observe_candidates");
            Ok(self
                .data
                .borrow()
                .editor
                .as_ref()
                .map(|editor| editor.candidates.clone())
                .unwrap_or_default())
        }

        fn existing_document_open(&mut self) -> Result<bool, EngineError> {
            self.log("existing_document_open");
            Ok(self.data.borrow().existing_document)
        }

        fn journal_ready(&mut self) -> Result<bool, EngineError> {
            self.log("journal_ready");
            Ok(self.data.borrow().journal)
        }

        fn materials_command_ready(&mut self) -> Result<bool, EngineError> {
            self.log("materials_command_ready");
            Ok(self.data.borrow().materials_command)
        }

        fn navigate(&mut self, step: NavStep) -> Result<(), EngineError> {
            self.log(format!("navigate:{}", step.key()));
            let mut data = self.data.borrow_mut();
            match step {
                NavStep::Warehouse => data.materials_command = true,
                NavStep::Materials => data.journal = true,
            }
            Ok(())
        }

        fn click_create(&mut self) -> Result<(), EngineError> {
            self.log("click_create");
            let id = self.data.borrow().next_form_id.clone();
            self.data.borrow_mut().form = Some(FormState {
                id,
                ..empty_form()
            });
            Ok(())
        }

        fn write_header(&mut self, field: HeaderField, value: &str) -> Result<(), EngineError> {
            self.log(format!("write_header:{}", field.key()));
            let mut data = self.data.borrow_mut();
            let works = data.write_header_works;
            if let Some(form) = data.form.as_mut() {
                form.header
                    .set(field, Some(if works { value.into() } else { "Неверно".into() }));
            }
            Ok(())
        }

        fn add_row(&mut self) -> Result<(), EngineError> {
            self.log("add_row");
            let mut data = self.data.borrow_mut();
            // Clicking away from an open qty editor commits its value (1C
            // auto-commits on focus loss; live-proven without Tab).
            if let Some(editor) = data.editor.take() {
                if let EditTarget::Cell {
                    row,
                    key: CellKey::Qty,
                } = editor.target
                {
                    if let Some(form) = data.form.as_mut() {
                        if let Some(row_data) = form.rows.get_mut(row) {
                            row_data.qty = Some(editor.value.clone());
                        }
                    }
                }
            }
            if data.add_row_works {
                if let Some(form) = data.form.as_mut() {
                    form.rows.push(empty_row());
                }
            }
            Ok(())
        }

        fn open_editor(&mut self, target: EditTarget) -> Result<EditorKind, EngineError> {
            self.log(format!("open_editor:{}", target.step()));
            let current = {
                let data = self.data.borrow();
                let form = data.form.as_ref().cloned().unwrap_or_else(empty_form);
                match target {
                    EditTarget::Header(field) => form.header.get(field).flatten().unwrap_or_default(),
                    EditTarget::Costs(field) => {
                        data.costs.get(&field).cloned().unwrap_or_default()
                    }
                    EditTarget::Cell { row, key } => form
                        .rows
                        .get(row)
                        .map(|row| row.get(key))
                        .unwrap_or(None)
                        .unwrap_or_default(),
                }
            };
            let kind = match target {
                EditTarget::Header(HeaderField::Date) | EditTarget::Header(HeaderField::Comment) => {
                    EditorKind::Edit
                }
                EditTarget::Cell {
                    key: CellKey::Qty, ..
                } if self.data.borrow().qty_edit => EditorKind::Edit,
                _ => EditorKind::ComboBox,
            };
            self.data.borrow_mut().editor = Some(FakeEditor {
                target,
                kind,
                value: current,
                focused: true,
                candidates: Vec::new(),
            });
            Ok(kind)
        }

        fn replace_editor_text(&mut self, value: &str) -> Result<(), EngineError> {
            self.log(format!("type:{value}"));
            let mut data = self.data.borrow_mut();
            let suggestions = data.suggestions.get(value).cloned().unwrap_or_default();
            let Some(editor) = data.editor.as_mut() else {
                return Err(EngineError::NeedsHelp("Нет открытого редактора".into()));
            };
            editor.value = value.into();
            editor.candidates = suggestions
                .into_iter()
                .enumerate()
                .map(|(index, name)| Candidate {
                    name,
                    rect: [0, 30 + index as i32 * 29, 300, 59 + index as i32 * 29],
                    runtime_id: vec![100, index as i32],
                })
                .collect();
            Ok(())
        }

        fn click_candidate(&mut self, candidate: &Candidate) -> Result<(), EngineError> {
            self.log(format!("click_candidate:{}", candidate.name));
            let mut data = self.data.borrow_mut();
            let Some(editor) = data.editor.take() else {
                return Err(EngineError::NeedsHelp("Подсказка без редактора".into()));
            };
            if !editor.candidates.iter().any(|item| item.runtime_id == candidate.runtime_id) {
                return Err(EngineError::NeedsHelp("Подсказка исчезла".into()));
            }
            match editor.target {
                EditTarget::Costs(field) => {
                    data.costs.insert(field, candidate.name.clone());
                }
                EditTarget::Header(field) => {
                    let Some(form) = data.form.as_mut() else {
                        return Err(EngineError::NeedsHelp("Форма исчезла".into()));
                    };
                    form.header.set(field, Some(candidate.name.clone()));
                }
                EditTarget::Cell { row, key } => {
                    let Some(form) = data.form.as_mut() else {
                        return Err(EngineError::NeedsHelp("Форма исчезла".into()));
                    };
                    let Some(row) = form.rows.get_mut(row) else {
                        return Err(EngineError::NeedsHelp("Строка исчезла".into()));
                    };
                    row.set(key, Some(candidate.name.clone()));
                    if key == CellKey::Name {
                        row.unit = Some("шт".into());
                        row.account = Some("10.01".into());
                    }
                }
            }
            Ok(())
        }

        fn commit_editor(&mut self) -> Result<(), EngineError> {
            self.log("commit_editor");
            self.commit_active_editor();
            Ok(())
        }

        fn commit_via_comment(&mut self) -> Result<(), EngineError> {
            self.log("commit_via_comment");
            self.commit_active_editor();
            Ok(())
        }

        fn discard_editor(&mut self) -> Result<(), EngineError> {
            self.log("discard_editor");
            self.data.borrow_mut().editor = None;
            Ok(())
        }

        fn expand_editor(&mut self) -> Result<(), EngineError> {
            self.log("expand_editor");
            Ok(())
        }

        fn costs_open(&mut self) -> Result<bool, EngineError> {
            self.log("costs_open");
            Ok(self.data.borrow().costs_open)
        }

        fn open_costs(&mut self) -> Result<(), EngineError> {
            self.log("open_costs");
            self.data.borrow_mut().costs_open = true;
            Ok(())
        }

        fn observe_cost(&mut self, field: HeaderField) -> Result<Option<String>, EngineError> {
            self.log(format!("observe_cost:{}", field.key()));
            let data = self.data.borrow();
            if !data.costs_open {
                return Ok(None);
            }
            Ok(Some(data.costs.get(&field).cloned().unwrap_or_default()))
        }

        fn wait_cost_schema(&mut self) -> Result<(), EngineError> {
            self.log("wait_cost_schema");
            Ok(())
        }

        fn close_costs(&mut self) -> Result<(), EngineError> {
            self.log("close_costs");
            self.data.borrow_mut().costs_open = false;
            Ok(())
        }

        fn observe_product(&mut self) -> Result<Option<String>, EngineError> {
            self.log("observe_product");
            Ok(None)
        }
    }

    fn report() -> Value {
        json!({
            "status": "confirmed",
            "expense_article_status": "confirmed",
            "doc_date": "24.11.2026",
            "warehouse": "Основной склад",
            "purpose_1c": "Списание материалов",
            "comment_1c": "Дом 12",
            "account_debet": "20.01",
            "nomenclature_group_1c": "Материалы",
            "expense_article_1c": "Материальные расходы",
            "department_1c": "Демо",
            "account_credit": "10.01",
            "items": [
                {"status": "confirmed", "raw_name": "Леска", "matched_1c": "Леска 3,0мм",
                 "qty": "2", "unit": "шт"},
                {"status": "confirmed", "raw_name": "Перчатки", "matched_1c": "Перчатки х/б",
                 "qty": "5", "unit": "шт"}
            ]
        })
    }

    fn expected() -> ExpectedDocument {
        ExpectedDocument::from_report(&report()).unwrap()
    }

    fn configure(mut data: FakeData) -> FakeData {
        for value in [
            "Основной склад",
            "Списание материалов",
            "Леска 3,0мм",
            "Перчатки х/б",
            "Демо",
            "Материалы",
            "Материальные расходы",
        ] {
            data.suggestions
                .insert(value.into(), vec![value.to_string()]);
        }
        data.suggestions
            .insert("2001".into(), vec!["20.01".into()]);
        data
    }

    fn filled_costs() -> BTreeMap<HeaderField, String> {
        [
            (HeaderField::Debit, "20.01"),
            (HeaderField::Department, "Демо"),
            (HeaderField::Group, "Материалы"),
            (HeaderField::Article, "Материальные расходы"),
        ]
        .into_iter()
        .map(|(field, value)| (field, value.to_string()))
        .collect()
    }

    fn limits() -> Limits {
        Limits {
            poll_ms: 1,
            form_ms: 50,
            journal_ms: 50,
            value_ms: 50,
            suggestion_ms: 50,
            costs_inline_ms: 10,
            close_ms: 50,
        }
    }

    fn run(
        data: FakeData,
        expected: ExpectedDocument,
        progress: Progress,
    ) -> (Result<RunReport, EngineError>, Rc<RefCell<FakeData>>, Vec<String>) {
        run_with(
            data,
            expected,
            progress,
            RunOptions {
                limits: limits(),
                require_costs: false,
                control: None,
            },
        )
    }

    fn run_with(
        data: FakeData,
        expected: ExpectedDocument,
        progress: Progress,
        options: RunOptions,
    ) -> (Result<RunReport, EngineError>, Rc<RefCell<FakeData>>, Vec<String>) {
        let data = Rc::new(RefCell::new(data));
        let screen = FakeScreen {
            data: Rc::clone(&data),
        };
        let log = Rc::clone(&data);
        let sink: ProgressSink = Box::new(move |progress: &Progress| {
            log.borrow_mut().log.push(format!(
                "save:c{}:f{}:r{}:a{}",
                progress.creation_intent as u8,
                progress.fill_intents.len(),
                progress.reference_intents.len(),
                progress.add_intents.len()
            ));
            Ok(())
        });
        let mut engine =
            Engine::with_options(screen, expected, progress, Some(sink), options).unwrap();
        let result = engine.run();
        let events = data.borrow().log.clone();
        (result, data, events)
    }

    fn events(log: &[String]) -> Vec<String> {
        log.iter()
            .filter(|event| event.as_str() != "guard")
            .cloned()
            .collect()
    }

    fn passes(report: &Result<RunReport, EngineError>) -> bool {
        match report {
            Ok(report) => report.verify["ok"].as_bool().unwrap_or(false),
            Err(error) => panic!("engine failed: {error}"),
        }
    }

    #[test]
    fn happy_path_navigates_creates_and_fills() {
        let (result, data, log) = run(configure(FakeData::healthy()), expected(), Progress::default());
        assert!(passes(&result));
        let report = result.unwrap();
        let data = data.borrow();
        let form = data.form.as_ref().unwrap();
        assert_eq!(form.header.warehouse.as_deref(), Some("Основной склад"));
        assert_eq!(form.header.purpose.as_deref(), Some("Списание материалов"));
        assert_eq!(form.header.comment.as_deref(), Some("Дом 12"));
        assert_eq!(form.rows.len(), 2);
        assert_eq!(form.rows[0].name.as_deref(), Some("Леска 3,0мм"));
        assert_eq!(form.rows[0].qty.as_deref(), Some("2"));
        assert_eq!(form.rows[1].name.as_deref(), Some("Перчатки х/б"));
        assert_eq!(report.rows, 2);
        assert_eq!(report.costs, "filled");
        assert_eq!(
            data.costs.get(&HeaderField::Debit).map(String::as_str),
            Some("20.01")
        );
        assert_eq!(
            data.costs.get(&HeaderField::Article).map(String::as_str),
            Some("Материальные расходы")
        );

        let events = events(&log);
        let position = |needle: &str| {
            events
                .iter()
                .position(|event| event == needle)
                .unwrap_or_else(|| panic!("missing {needle}: {events:?}"))
        };
        assert!(position("navigate:warehouse") < position("navigate:materials"));
        assert!(position("save:c1:f0:r0:a0") < position("click_create"));
        assert!(position("click_create") < position("write_header:comment"));
        assert!(events.iter().any(|event| event == "type:Леска 3,0мм"));
        assert!(events.iter().any(|event| event == "type:2"));
        assert!(position("click_candidate:Леска 3,0мм") < position("open_editor:row.0.qty"));
        let last_capture = events
            .iter()
            .rposition(|event| event == "read_full_form")
            .unwrap();
        assert!(last_capture > position("type:5"));
    }

    #[test]
    fn qty_accepts_edit_editor() {
        let data = FakeData {
            qty_edit: true,
            ..configure(FakeData::healthy())
        };
        let (result, data, log) = run(data, expected(), Progress::default());
        assert!(passes(&result));
        let data = data.borrow();
        let form = data.form.as_ref().unwrap();
        assert_eq!(form.rows[0].qty.as_deref(), Some("2"));
        assert_eq!(form.rows[1].qty.as_deref(), Some("5"));
        assert!(events(&log).iter().any(|event| event == "type:2"));
    }

    #[test]
    fn last_row_commits_via_comment_not_tab() {
        // Live-proven trap: Tab after the last qty opens the account combo
        // and the open editor pins the table for the final read. The last
        // row must commit through the comment click instead.
        let (result, data, log) = run(configure(FakeData::healthy()), expected(), Progress::default());
        assert!(passes(&result));
        let data = data.borrow();
        let form = data.form.as_ref().unwrap();
        assert_eq!(form.rows[1].qty.as_deref(), Some("5"));
        let events = events(&log);
        let comment = events
            .iter()
            .position(|event| event == "commit_via_comment")
            .unwrap_or_else(|| panic!("missing commit_via_comment: {events:?}"));
        let typed = events
            .iter()
            .position(|event| event == "type:5")
            .unwrap_or_else(|| panic!("missing type:5: {events:?}"));
        assert!(comment > typed);
        assert_eq!(
            events.iter().filter(|event| **event == "commit_via_comment").count(),
            1
        );
    }

    #[test]
    fn operator_cancel_stops_between_rows_without_input() {
        let control: ControlFlag = std::sync::Arc::new(RunControl {
            cancel: std::sync::atomic::AtomicBool::new(true),
            ..RunControl::default()
        });
        let options = RunOptions {
            limits: limits(),
            require_costs: false,
            control: Some(std::sync::Arc::clone(&control)),
        };
        let (result, data, log) =
            run_with(configure(FakeData::healthy()), expected(), Progress::default(), options);
        let error = match result {
            Err(EngineError::NeedsHelp(message)) => message,
            other => panic!("expected NeedsHelp, got {other:?}"),
        };
        assert!(
            error.contains("Остановлено оператором"),
            "unexpected message: {error}"
        );
        // The stop lands before any row input. Depending on where the
        // operator pressed stop, prepare may or may not have run; the
        // guarantee is that no row was added and no row value was typed.
        let events = events(&log);
        assert!(!events.iter().any(|event| event == "add_row"));
        assert!(
            !events.iter().any(|event| event == "type:Леска 3,0мм"),
            "row value typed after cancel: {events:?}"
        );
        let data = data.borrow();
        if let Some(form) = data.form.as_ref() {
            assert!(form.rows.is_empty());
        }
    }

    #[test]
    fn equal_values_are_skipped_without_input() {
        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        form.rows = vec![
            RowState {
                name: Some("Леска 3,0мм".into()),
                qty: Some("2".into()),
                unit: Some("шт".into()),
                account: Some("10.01".into()),
            },
            RowState {
                name: Some("Перчатки х/б".into()),
                qty: Some("5".into()),
                unit: Some("шт".into()),
                account: Some("10.01".into()),
            },
        ];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        for step in ["header.warehouse", "header.purpose", "row.0.name", "row.1.name"] {
            progress.resolved_references.insert(step.into());
        }
        let data = FakeData {
            form: Some(form),
            journal: true,
            materials_command: true,
            costs: filled_costs(),
            costs_open: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), progress);
        assert!(passes(&result));
        let events = events(&log);
        assert!(!events.iter().any(|event| event.starts_with("write_header")));
        assert!(!events.iter().any(|event| event.starts_with("open_editor")));
        assert!(!events.iter().any(|event| event == "add_row"));
        let report = result.unwrap();
        assert!(report.written.is_empty());
        assert!(report.skipped.contains(&"row.0.qty".into()));
        assert!(report.skipped.contains(&"header.comment".into()));
    }

    #[test]
    fn transient_reads_are_retried_but_inputs_are_not() {
        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        form.rows = vec![
            RowState {
                name: Some("Леска 3,0мм".into()),
                qty: Some("2".into()),
                unit: Some("шт".into()),
                account: Some("10.01".into()),
            },
            RowState {
                name: Some("Перчатки х/б".into()),
                qty: Some("5".into()),
                unit: Some("шт".into()),
                account: Some("10.01".into()),
            },
        ];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        for step in ["header.warehouse", "header.purpose", "row.0.name", "row.1.name"] {
            progress.resolved_references.insert(step.into());
        }
        let data = FakeData {
            form: Some(form),
            journal: true,
            form_transient: 1,
            row_count_transient: 1,
            costs: filled_costs(),
            costs_open: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), progress);
        assert!(passes(&result));
        let events = events(&log);
        assert!(!events.iter().any(|event| event.starts_with("write_header")));
        assert!(!events.iter().any(|event| event.starts_with("open_editor")));
    }

    #[test]
    fn duplicate_create_is_blocked_after_intent() {
        let mut progress = Progress::default();
        progress.creation_intent = true;
        progress.expected_digest = expected_digest(&expected());
        let data = FakeData {
            journal: true,
            materials_command: true,
            ..FakeData::healthy()
        };
        let (result, _, log) = run(data, expected(), progress);
        match result {
            Err(EngineError::Uncertain(message)) => {
                assert!(message.contains("Повторное нажатие «Создать» запрещено"), "{message}")
            }
            other => panic!("expected Uncertain, got {other:?}"),
        }
        assert!(!events(&log).iter().any(|event| event == "click_create"));
    }

    #[test]
    fn repeated_materials_navigation_is_blocked() {
        let mut progress = Progress::default();
        progress.expected_digest = expected_digest(&expected());
        progress.navigation_intents.insert("warehouse".into());
        progress.navigation_intents.insert("materials".into());
        let data = FakeData {
            materials_command: true,
            ..FakeData::healthy()
        };
        let (result, _, log) = run(data, expected(), progress);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Повторное нажатие запрещено"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
        assert!(!events(&log).iter().any(|event| event == "navigate:materials"));
    }

    #[test]
    fn manual_cell_blocks_writes() {
        let mut form = empty_form();
        form.rows = vec![RowState {
            name: Some("Чужой материал".into()),
            ..Default::default()
        }];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        progress.resolved_references.insert("header.warehouse".into());
        progress.resolved_references.insert("header.purpose".into());
        let data = FakeData {
            form: Some(form),
            journal: true,
            materials_command: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), progress);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("ручные данные сохранены"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}\nlog: {:?}", events(&log)),
        }
        assert!(!events(&log)
            .iter()
            .any(|event| event == "open_editor:row.0.name"));
    }

    #[test]
    fn existing_rows_cannot_be_adopted() {
        let mut form = empty_form();
        form.rows = vec![RowState::default()];
        let data = FakeData {
            form: Some(form),
            journal: true,
            ..FakeData::healthy()
        };
        let (result, _, _) = run(data, expected(), Progress::default());
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Начальная форма не пуста"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
    }

    #[test]
    fn numbered_form_is_not_touched() {
        let mut form = empty_form();
        form.header.number = Some("0001".into());
        let data = FakeData {
            form: Some(form),
            journal: true,
            ..FakeData::healthy()
        };
        let (result, _, _) = run(data, expected(), Progress::default());
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("уже есть номер"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
    }

    #[test]
    fn unconfirmed_header_write_stops_without_replay() {
        let data = FakeData {
            write_header_works: false,
            journal: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), Progress::default());
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("не подтвердила введённое значение"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
        let writes = events(&log)
            .iter()
            .filter(|event| event.starts_with("write_header"))
            .count();
        assert_eq!(writes, 1, "the header write must never be replayed");
    }

    #[test]
    fn ambiguous_suggestions_stop_before_click() {
        let mut data = configure(FakeData::healthy());
        data.suggestions.insert(
            "Леска 3,0мм".into(),
            vec!["Леска 3,0мм (1)".into(), "Леска 3,0мм (2)".into()],
        );
        let (result, _, log) = run(data, expected(), Progress::default());
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Неоднозначная подсказка"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
        assert!(
            !events(&log)
                .iter()
                .any(|event| event == "click_candidate:Леска 3,0мм (1)"
                    || event == "click_candidate:Леска 3,0мм (2)"),
            "clicks: {:?}",
            events(&log)
        );
    }

    #[test]
    fn changed_expected_document_cannot_resume() {
        let mut progress = Progress::default();
        progress.expected_digest = "other".into();
        let data = FakeData::healthy();
        let data = Rc::new(RefCell::new(data));
        let screen = FakeScreen {
            data: Rc::clone(&data),
        };
        let result = Engine::new(screen, expected(), progress, None);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Нельзя сменить данные"), "{message}")
            }
            _ => panic!("expected NeedsHelp from the constructor"),
        }
    }

    #[test]
    fn unconfirmed_add_row_blocks_the_second_press() {
        let data = FakeData {
            add_row_works: false,
            journal: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), Progress::default());
        match result {
            Err(EngineError::Uncertain(message)) => {
                assert!(message.contains("Повторное нажатие «Добавить» запрещено"), "{message}")
            }
            other => panic!("expected Uncertain, got {other:?}"),
        }
        assert_eq!(
            events(&log).iter().filter(|event| *event == "add_row").count(),
            1
        );

        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        progress.add_intents.insert(0);
        progress.resolved_references.insert("header.warehouse".into());
        progress.resolved_references.insert("header.purpose".into());
        let data = FakeData {
            form: Some(form),
            journal: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, log) = run(data, expected(), progress);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Не подтверждено добавление строки"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
        assert!(!events(&log).iter().any(|event| event == "add_row"));
    }

    #[test]
    fn typed_reference_resumes_without_retyping() {
        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        form.rows = vec![RowState {
            name: Some(String::new()),
            qty: Some("2".into()),
            ..Default::default()
        }];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        for step in ["header.warehouse", "header.purpose"] {
            progress.resolved_references.insert(step.into());
        }
        progress
            .fill_intents
            .insert("row.0.name".into(), "Леска 3,0мм".into());
        progress.reference_intents.insert(
            "row.0.name".into(),
            ReferenceIntent {
                query: "Леска 3,0мм".into(),
                stage: ReferenceStage::Typed,
            },
        );
        let mut data = configure(FakeData {
            form: Some(form),
            journal: true,
            costs: filled_costs(),
            costs_open: true,
            ..FakeData::healthy()
        });
        data.editor = Some(FakeEditor {
            target: EditTarget::Cell {
                row: 0,
                key: CellKey::Name,
            },
            kind: EditorKind::ComboBox,
            value: "Леска 3,0мм".into(),
            focused: true,
            candidates: vec![Candidate {
                name: "Леска 3,0мм".into(),
                rect: [0, 30, 300, 59],
                runtime_id: vec![100, 0],
            }],
        });
        let (result, _, log) = run(data, expected(), progress);
        assert!(passes(&result));
        let events = events(&log);
        assert!(!events.iter().any(|event| event == "type:Леска 3,0мм"));
        assert_eq!(
            events
                .iter()
                .filter(|event| *event == "click_candidate:Леска 3,0мм")
                .count(),
            1
        );
    }

    #[test]
    fn typed_reference_without_editor_stops() {
        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        form.rows = vec![RowState {
            name: Some(String::new()),
            ..Default::default()
        }];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        for step in ["header.warehouse", "header.purpose"] {
            progress.resolved_references.insert(step.into());
        }
        progress
            .fill_intents
            .insert("row.0.name".into(), "Леска 3,0мм".into());
        progress.reference_intents.insert(
            "row.0.name".into(),
            ReferenceIntent {
                query: "Леска 3,0мм".into(),
                stage: ReferenceStage::Typed,
            },
        );
        let data = FakeData {
            form: Some(form),
            journal: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, _) = run(data, expected(), progress);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Результат ввода ссылки неизвестен"), "{message}")
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
    }

    #[test]
    fn final_verify_failure_is_reported() {
        let mut form = empty_form();
        form.header.warehouse = Some("Основной склад".into());
        form.header.purpose = Some("Списание материалов".into());
        form.header.comment = Some("Дом 12".into());
        form.rows = vec![RowState {
            name: Some("Леска 3,0мм".into()),
            qty: Some("2".into()),
            unit: None,
            account: Some("10.01".into()),
        }];
        let mut progress = Progress::default();
        progress.form_id = Some(form.id.clone());
        progress.expected_digest = expected_digest(&expected());
        for step in [
            "header.warehouse",
            "header.purpose",
            "row.0.name",
            "row.1.name",
        ] {
            progress.resolved_references.insert(step.into());
        }
        let data = FakeData {
            form: Some(form),
            journal: true,
            ..configure(FakeData::healthy())
        };
        let (result, _, _) = run(data, expected(), progress);
        match result {
            Err(EngineError::NeedsHelp(message)) => {
                assert!(message.contains("Документ не подтверждён"), "{message}");
            }
            other => panic!("expected NeedsHelp, got {other:?}"),
        }
    }
}
