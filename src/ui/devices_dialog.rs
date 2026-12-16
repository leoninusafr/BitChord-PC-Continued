//! Clean Spotify-style "Connect to a device" / Audio Output overlay.

use egui::{Color32, Rect, Sense, pos2, vec2};

use super::widgets::{self, icon_button};
use super::{App, glyphs};
use crate::theme::{self, icon};

pub fn devices_dialog(app: &mut App, ctx: &egui::Context) {
    if !app.devices_open {
        return;
    }

    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("devices-modal-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let resp = ui.allocate_response(screen.size(), Sense::click());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            if resp.clicked() {
                app.devices_open = false;
            }
        });

    let w = 400.0f32.min(screen.width() - 32.0);
    let h = 440.0f32.min(screen.height() - 48.0);
    let modal_rect = Rect::from_center_size(screen.center(), vec2(w, h));

    egui::Area::new(egui::Id::unique("devices-modal-window"))
        .order(egui::Order::Tooltip)
        .fixed_pos(modal_rect.min)
        .show(ctx, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect), |ui| {
                ui.painter().rect_filled(modal_rect, 14.0, theme::panel(0.97));
                ui.painter().rect_stroke(modal_rect, 14.0, egui::Stroke::new(1.0, theme::glass(0.14)), egui::StrokeKind::Inside);
                widgets::soft_shadow(ui, modal_rect, 14.0, 28.0, 0.48);

                ui.set_clip_rect(modal_rect);
                let inner = modal_rect.shrink(18.0);

                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    // Header
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Connect to a device").font(theme::bold(17.0)).color(theme::text()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, icon::X, 15.0, "Close", false).clicked() {
                                app.devices_open = false;
                            }
                            ui.add_space(4.0);
                            let snap = app.connect.snapshot.lock().unwrap().clone();
                            if snap.scanning {
                                ui.spinner();
                            } else if widgets::pill(ui, "Scan", None, false).clicked() {
                                app.connect.scan();
                            }
                        });
                    });
                    ui.add_space(12.0);

                    let snap = app.connect.snapshot.lock().unwrap().clone();
                    let any_connected = snap.devices.iter().any(|d| d.connected);
                    let accent = app.accent_color();

                    egui::ScrollArea::vertical().id_salt("devices-modal-scroll").auto_shrink([false, false]).show(ui, |ui| {
                        let row_w = ui.available_width();

                        // 1. This computer
                        let (pc_rect, pc_resp) = ui.allocate_exact_size(vec2(row_w, 56.0), Sense::click());
                        let pc_resp = pc_resp.on_hover_cursor(if any_connected {
                            egui::CursorIcon::PointingHand
                        } else {
                            egui::CursorIcon::Default
                        });
                        let pc_h = theme::anim_bool(ui.ctx(), pc_resp.id.with("h"), pc_resp.hovered(), 0.12);
                        let pc_active = !any_connected;
                        ui.painter().rect_filled(
                            pc_rect,
                            10.0,
                            if pc_active {
                                theme::with_alpha(accent, 0.12)
                            } else {
                                theme::glass(0.05 + 0.04 * pc_h)
                            },
                        );
                        if pc_active {
                            ui.painter().rect_stroke(pc_rect, 10.0, egui::Stroke::new(1.0, theme::with_alpha(accent, 0.6)), egui::StrokeKind::Inside);
                        }
                        glyphs::draw(
                            ui,
                            pos2(pc_rect.left() + 24.0, pc_rect.center().y),
                            20.0,
                            glyphs::DEVICES,
                            if pc_active { accent } else { theme::text_dim() },
                        );
                        widgets::text_at(
                            ui,
                            pos2(pc_rect.left() + 48.0, pc_rect.top() + 10.0),
                            "This computer",
                            theme::semibold(14.0),
                            if pc_active { accent } else { theme::text() },
                            row_w - 64.0,
                        );
                        widgets::text_at(
                            ui,
                            pos2(pc_rect.left() + 48.0, pc_rect.top() + 30.0),
                            if pc_active { "Listening on this PC" } else { "Switch audio back to this PC" },
                            theme::regular(12.0),
                            if pc_active { accent } else { theme::text_dim() },
                            row_w - 64.0,
                        );
                        if pc_resp.clicked() && any_connected {
                            app.connect.disconnect();
                        }

                        // Active pairing code prompt (only while pairing)
                        if let Some(p) = &snap.pairing {
                            ui.add_space(10.0);
                            egui::Frame::new()
                                .fill(theme::glass(0.08))
                                .corner_radius(10.0)
                                .inner_margin(12.0)
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(format!("Pairing with {}", p.name)).font(theme::semibold(13.0)).color(theme::text()));
                                    if let Some(code) = &p.code {
                                        let spaced = format!("{} {}", &code[..3.min(code.len())], &code[3.min(code.len())..]);
                                        ui.label(egui::RichText::new(spaced).font(theme::bold(24.0)).color(accent));
                                        ui.label(egui::RichText::new(&p.status).font(theme::regular(12.0)).color(theme::text_dim()));
                                    } else if let Some(err) = &p.error {
                                        ui.label(egui::RichText::new(err).font(theme::regular(12.0)).color(Color32::from_rgb(248, 113, 113)));
                                    } else {
                                        ui.label(egui::RichText::new(&p.status).font(theme::regular(12.0)).color(theme::text_dim()));
                                    }
                                });
                        }

                        ui.add_space(10.0);

                        // 2. Phones (paired or discovered on Wi-Fi)
                        if snap.devices.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new("No phones found. Open BitChord on your phone on the same Wi-Fi and press Scan.")
                                    .font(theme::regular(12.5))
                                    .color(theme::text_faint()),
                            );
                        } else {
                            for dev in &snap.devices {
                                let (rect, row_resp) = ui.allocate_exact_size(vec2(row_w, 58.0), Sense::click());
                                let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                let h = theme::anim_bool(ui.ctx(), row_resp.id.with("h"), row_resp.hovered(), 0.12);
                                ui.painter().rect_filled(
                                    rect,
                                    10.0,
                                    if dev.connected {
                                        theme::with_alpha(accent, 0.12)
                                    } else {
                                        theme::glass(0.05 + 0.04 * h)
                                    },
                                );
                                if dev.connected {
                                    ui.painter().rect_stroke(rect, 10.0, egui::Stroke::new(1.0, theme::with_alpha(accent, 0.6)), egui::StrokeKind::Inside);
                                }

                                // Reserve space on the right for the action buttons so text never overlaps
                                let btn_reserve = if dev.connected { 136.0 } else if dev.paired { 126.0 } else { 80.0 };
                                let text_w = (row_w - 28.0 - btn_reserve).max(80.0);

                                let title_col = if dev.connected { accent } else { theme::text() };
                                widgets::text_at(ui, pos2(rect.left() + 14.0, rect.top() + 10.0), &dev.name, theme::semibold(14.0), title_col, text_w);

                                let sub = if dev.connected {
                                    if let Some(st) = &dev.state && let Some(tr) = &st.track {
                                        format!("Connected · {}", tr.title)
                                    } else {
                                        "Connected".to_owned()
                                    }
                                } else if dev.paired {
                                    "Saved phone".to_owned()
                                } else {
                                    "Nearby on Wi-Fi".to_owned()
                                };
                                widgets::text_at(
                                    ui,
                                    pos2(rect.left() + 14.0, rect.top() + 31.0),
                                    &sub,
                                    theme::regular(12.0),
                                    if dev.connected { accent } else { theme::text_dim() },
                                    text_w,
                                );

                                // Right-aligned buttons inside the reserved area
                                let btn_area = Rect::from_min_max(
                                    pos2(rect.right() - btn_reserve, rect.top()),
                                    pos2(rect.right() - 10.0, rect.bottom()),
                                );
                                let mut clicked_action = false;
                                ui.scope_builder(egui::UiBuilder::new().max_rect(btn_area), |ui| {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if dev.connected {
                                            if icon_button(ui, icon::X, 14.0, "Disconnect", false).clicked() {
                                                app.connect.disconnect();
                                                clicked_action = true;
                                            }
                                            if widgets::pill(ui, "Play here", None, true).clicked() {
                                                app.actions.push(super::Action::ConnectHandoffToPhone);
                                                clicked_action = true;
                                            }
                                        } else if dev.paired {
                                            if icon_button(ui, icon::TRASH_2, 14.0, "Forget phone", false).clicked() {
                                                app.connect.forget(dev.id.clone());
                                                clicked_action = true;
                                            }
                                            if widgets::pill(ui, "Connect", None, true).clicked() {
                                                app.connect.connect(dev.id.clone());
                                                clicked_action = true;
                                            }
                                        } else if widgets::pill(ui, "Pair", None, true).clicked() {
                                            app.connect.pair(dev.host.clone(), dev.port, dev.name.clone());
                                            clicked_action = true;
                                        }
                                    });
                                });

                                // Clicking the row itself also performs the primary action
                                if row_resp.clicked() && !clicked_action {
                                    if dev.connected {
                                        app.actions.push(super::Action::ConnectHandoffToPhone);
                                    } else if dev.paired {
                                        app.connect.connect(dev.id.clone());
                                    } else {
                                        app.connect.pair(dev.host.clone(), dev.port, dev.name.clone());
                                    }
                                }
                                ui.add_space(6.0);
                            }
                        }

                        ui.add_space(8.0);

                        // Subtle optional footer for manual IP fallback
                        ui.horizontal(|ui| {
                            let label = if app.devices_show_qr { "Hide IP entry" } else { "Enter IP manually" };
                            if ui.link(egui::RichText::new(label).font(theme::regular(12.0)).color(theme::text_dim())).clicked() {
                                app.devices_show_qr = !app.devices_show_qr;
                            }
                        });
                        if app.devices_show_qr {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let edit = ui.add(
                                    egui::TextEdit::singleline(&mut app.connect_manual_ip)
                                        .hint_text("192.168.1.50")
                                        .desired_width(200.0),
                                );
                                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let ip = app.connect_manual_ip.trim().to_owned();
                                if (widgets::pill(ui, "Pair IP", None, false).clicked() || enter) && !ip.is_empty() {
                                    let (host, port) = if let Some((h, p)) = ip.rsplit_once(':') {
                                        (h.to_owned(), p.parse().unwrap_or(crate::connect::CONNECT_DEFAULT_PORT))
                                    } else {
                                        (ip.clone(), crate::connect::CONNECT_DEFAULT_PORT)
                                    };
                                    app.connect.pair(host, port, ip);
                                }
                            });
                        }
                    });
                });
            });
        });
}
