mod file_source;
mod socket_source;
mod traces;
use anyhow::Result;
use benchix_tracing::TraceType;
use bytesize::ByteSize;
use egui_extras::{Column, TableBuilder};
use egui_plot::{Legend, Line, Plot, PlotPoint, VLine};
use rfd::FileDialog;
use std::fmt::Debug;
use std::fs::File;
use std::io::BufWriter;
use std::mem::take;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, CentralPanel, KeyboardShortcut, MenuBar, Modifiers, Panel, ScrollArea, Sense, TextEdit,
};

use crate::file_source::FileSource;
use crate::socket_source::SocketSource;
use crate::traces::{TraceFilters, TraceOwned, Traces};

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    eframe::run_native(
        "Benchix Viewer",
        Default::default(),
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )?;

    Ok(())
}

/// Implementations *must* stop sending events when `Drop`ped
trait EventSource: Debug {
    fn collect_events(
        &mut self,
        events: Arc<Mutex<Vec<Arc<TraceOwned>>>>,
        notify: Box<dyn Fn() + Send>,
    );
}

#[derive(Debug)]
enum Command {
    SetSource(Box<dyn EventSource>),
    Save,
}

#[derive(Debug)]
struct Tracker<F>
where
    F: Fn(TraceType) -> Option<f64>,
{
    pub points: Vec<PlotPoint>,
    last_len: usize,
    f: F,
}

impl<F> Tracker<F>
where
    F: Fn(TraceType) -> Option<f64>,
{
    fn new(f: F) -> Self {
        Self {
            f,
            points: vec![],
            last_len: 0,
        }
    }
}

impl<F> Tracker<F>
where
    F: Fn(TraceType) -> Option<f64>,
{
    fn update_plot(&mut self, traces: &Vec<Arc<TraceOwned>>) {
        if traces.len() < self.last_len {
            // Must have been reset, start from scratch
            self.last_len = 0;
            self.points = vec![];
        }

        for trace in &traces[self.last_len..] {
            let trace = trace.borrow_event();
            if let Some(y) = (self.f)(trace.trace_type) {
                self.points
                    .push(PlotPoint::new(trace.timestamp as f64, y as f64));
            }
            self.last_len = traces.len();
        }
    }
}

fn kernel_heap_tracker(event: TraceType) -> Option<f64> {
    if let TraceType::ReportHeapUsage(usage) = event {
        Some(usage as f64)
    } else {
        None
    }
}

fn phys_mem_tracker(event: TraceType) -> Option<f64> {
    if let TraceType::ReportPhysMemUsage(usage) = event {
        Some(usage as f64)
    } else {
        None
    }
}

struct App {
    /// Trace events from kernel
    traces: Traces,
    /// Filter displayed events
    filters: TraceFilters,
    // Filter from last frame
    old_filters: TraceFilters,
    source: Option<Box<dyn EventSource>>,
    /// Commands to perform internal operations in the app
    commands: Vec<Command>,
    summary_open: bool,
    details_open: bool,
    selected_event: Option<Arc<TraceOwned>>,
    kernel_heap_tracker: Tracker<fn(TraceType) -> Option<f64>>,
    phys_mem_tracker: Tracker<fn(TraceType) -> Option<f64>>,
}

impl App {
    fn new(_cc: &eframe::CreationContext) -> Self {
        Self {
            traces: Traces::new(),
            filters: Default::default(),
            old_filters: Default::default(),
            source: None,
            commands: vec![],
            summary_open: true,
            details_open: true,
            selected_event: None,
            kernel_heap_tracker: Tracker::new(kernel_heap_tracker),
            phys_mem_tracker: Tracker::new(phys_mem_tracker),
        }
    }
}

impl App {
    fn set_source(&mut self, ctx: egui::Context, mut source: Box<dyn EventSource>) {
        source.collect_events(
            self.traces.events.clone(),
            Box::new(move || ctx.request_repaint()),
        );
        self.source = Some(source);
    }

    fn save(&self) {
        let events = self.traces.events.lock().unwrap();
        let items: Vec<_> = events.iter().map(|event| event.borrow_event()).collect();

        if let Some(path) = FileDialog::new().save_file() {
            let file = File::create(path).unwrap();
            let writer = BufWriter::new(file);
            let _ = postcard::to_io(&items, writer);
        }
    }

    fn handle_commands(&mut self, ctx: egui::Context) {
        let commands = take(&mut self.commands);
        for command in commands {
            match command {
                Command::SetSource(event_source) => self.set_source(ctx.clone(), event_source),
                Command::Save => self.save(),
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        {
            let events = self.traces.events.lock().unwrap();
            self.kernel_heap_tracker.update_plot(&events);
            self.phys_mem_tracker.update_plot(&events);

            let filtered_events: Vec<_> = events
                .iter()
                .filter(|t| self.filters.filter(t.borrow_event()))
                .collect();

            ui.input_mut(|i| {
                if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, egui::Key::S)) {
                    self.commands.push(Command::Save);
                }
                if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, egui::Key::O)) {
                    self.commands.push(Command::SetSource(Box::new(FileSource)));
                }
                if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, egui::Key::L)) {
                    self.commands
                        .push(Command::SetSource(Box::new(SocketSource::new())));
                }
            });

            Panel::top("top_panel").resizable(false).show(ui, |ui| {
                MenuBar::new().ui(ui, |ui| {
                    ui.menu_button("File", |ui| {
                        if ui.button("Quit").clicked() {
                            ui.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if ui.button("Save (Ctrl+S)").clicked() {
                            self.commands.push(Command::Save);
                        }
                        if ui.button("Open (Ctrl+O)").clicked() {
                            self.commands.push(Command::SetSource(Box::new(FileSource)));
                        }
                        if ui.button("Connect to socket (Ctrl+L)").clicked() {
                            self.commands
                                .push(Command::SetSource(Box::new(SocketSource::new())));
                        }
                    });
                });
            });

            Panel::bottom("bottom_bar").resizable(false).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} events collected.", events.len()));
                });
            });

            Panel::bottom("summary").resizable(true).show_collapsible(
                ui,
                &mut self.summary_open,
                |ui| {
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.heading("Summary");
                        ui.separator();

                        Plot::new("memory_plot")
                            .height(ui.available_height())
                            .legend(Legend::default())
                            .y_axis_formatter(|grid, _range| {
                                ByteSize::b(grid.value as u64).display().si().to_string()
                            })
                            .label_formatter(|pos| match pos {
                                egui_plot::HoverPosition::NearDataPoint {
                                    plot_name: _,
                                    position,
                                    index: _,
                                } => {
                                    Some(ByteSize::b(position.y as u64).display().si().to_string())
                                }
                                _ => None,
                            })
                            .show(ui, |plot_ui| {
                                plot_ui.line(
                                    Line::new("heap", self.kernel_heap_tracker.points.as_slice())
                                        .name("Kernel heap usage")
                                        .allow_band(false),
                                );
                                plot_ui.line(
                                    Line::new("phys", self.phys_mem_tracker.points.as_slice())
                                        .name("Physical memory usage")
                                        .allow_band(false),
                                );

                                if let Some(event) = &self.selected_event {
                                    plot_ui.vline(VLine::new(
                                        "selected",
                                        event.borrow_event().timestamp as f64,
                                    ));
                                }
                            });
                    });
                },
            );

            Panel::right("trace_details")
                .resizable(true)
                .show_collapsible(ui, &mut self.details_open, |ui| {
                    ScrollArea::both().show(ui, |ui| {
                        ui.heading("Trace details");
                        ui.separator();
                        match &self.selected_event {
                            Some(ev) => {
                                ui.label(format!("{:x?}", ev.borrow_event()));
                                if ui.button("Clear selection").clicked() {
                                    self.selected_event = None;
                                }
                            }
                            None => {
                                ui.label("No event selected");
                            }
                        }
                    });
                });

            CentralPanel::default().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Filters");
                    if ui.button("Select all").clicked() {
                        take(&mut self.filters);
                    }
                    if ui.button("Clear all").clicked() {
                        self.filters = TraceFilters::cleared();
                    }
                    ui.toggle_value(&mut self.filters.syscall_begin, "Syscall begin");
                    ui.toggle_value(&mut self.filters.syscall_end, "Syscall end");
                    ui.toggle_value(&mut self.filters.frame_allocate, "Frame allocate");
                    ui.toggle_value(&mut self.filters.frame_deallocate, "Frame deallocate");
                    ui.toggle_value(
                        &mut self.filters.mark_used_for_bitmap,
                        "Mark frames used for bitmap",
                    );
                    ui.toggle_value(
                        &mut self.filters.mark_usable_range,
                        "Mark usable frame range",
                    );
                    ui.toggle_value(
                        &mut self.filters.mark_highest_address,
                        "Mark highest address",
                    );
                    ui.toggle_value(&mut self.filters.heap_allocate, "Heap allocate");
                    ui.toggle_value(&mut self.filters.heap_deallocate, "Heap deallocate");
                    ui.toggle_value(&mut self.filters.report_heap_usage, "Report heap usage");
                    ui.toggle_value(
                        &mut self.filters.report_phys_mem_usage,
                        "Report physical memory usage",
                    );
                    ui.toggle_value(&mut self.filters.context_switch, "Context switch");
                    ui.toggle_value(&mut self.filters.lock, "Lock");
                    ui.toggle_value(&mut self.filters.msg, "Message");
                });

                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.filters.search).hint_text("Search"));
                    if ui.small_button("Clear").clicked() {
                        take(&mut self.filters.search);
                    }
                });

                let mut table_builder = TableBuilder::new(ui)
                    .striped(true)
                    .resizable(true)
                    .stick_to_bottom(true)
                    .column(Column::initial(150.).resizable(true))
                    .column(Column::initial(150.).resizable(true))
                    .column(Column::remainder())
                    .sense(Sense::click());

                if let Some(i) = filtered_events
                    .iter()
                    .position(|ev| Some(Arc::clone(ev)) == self.selected_event)
                    && self.old_filters != self.filters
                {
                    table_builder = table_builder.scroll_to_row(i, None);
                }

                table_builder
                    .header(20.0, |mut header| {
                        header.col(|ui| {
                            ui.label("Calling address");
                        });
                        header.col(|ui| {
                            ui.label("Timestamp");
                        });
                        header.col(|ui| {
                            ui.label("Trace");
                        });
                    })
                    .body(|body| {
                        body.rows(20.0, filtered_events.len(), |mut row| {
                            let i = row.index();

                            let selected =
                                self.selected_event == Some(Arc::clone(filtered_events[i]));

                            row.set_selected(selected);

                            row.col(|ui| {
                                ui.monospace(format!(
                                    "{:x}",
                                    filtered_events[i].borrow_event().calling_address
                                ));
                            });
                            row.col(|ui| {
                                ui.monospace(format!(
                                    "{}",
                                    filtered_events[i].borrow_event().timestamp
                                ));
                            });

                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(format!(
                                        "{:x?}",
                                        filtered_events[i].borrow_event().trace_type
                                    ))
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            if row.response().clicked() {
                                self.selected_event = Some(Arc::clone(filtered_events[i]));
                            }
                            if row.response().double_clicked() {
                                self.selected_event = Some(Arc::clone(filtered_events[i]));
                                take(&mut self.filters.search);
                            }
                        });
                    });
            });
        }

        self.old_filters = self.filters.clone();
        self.handle_commands(ui.clone());
    }
}
