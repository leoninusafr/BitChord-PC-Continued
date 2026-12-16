//! "Mit einem Gerät verbinden" / Spotify Connect style devices dialog.
//! Shows local playback outputs, active remote web controller sessions,
//! local network URL and authentic PNG QR code (NO ASCII/text QR code).

use egui::{Align2, Color32, Rect, Sense, pos2, vec2};

use super::widgets::icon_button;
use super::{App, glyphs};
use crate::theme::{self, icon};

pub fn devices_dialog(app: &mut App, ctx: &egui::Context) {
    if !app.devices_open {
        return;
    }

    let screen = ctx.content_rect();
    // Backdrop overlay
    egui::Area::new(egui::Id::unique("devices-modal-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let resp = ui.allocate_response(screen.size(), Sense::click());
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(160));
            if resp.clicked() {
                app.devices_open = false;
            }
        });

    let w = 480.0f32.min(screen.width() - 32.0);
    let h = 620.0f32.min(screen.height() - 40.0);
    let modal_rect = Rect::from_center_size(screen.center(), vec2(w, h));

    egui::Area::new(egui::Id::unique("devices-modal-window"))
        .order(egui::Order::Tooltip)
        .fixed_pos(modal_rect.min)
        .show(ctx, |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect), |ui| {
                // Acrylic dialog background with smooth rounded corners and subtle border
                ui.painter().rect_filled(modal_rect, 16.0, theme::panel(0.96));
                ui.painter().rect_stroke(modal_rect, 16.0, egui::Stroke::new(1.0, theme::glass(0.18)), egui::StrokeKind::Inside);
                super::widgets::soft_shadow(ui, modal_rect, 16.0, 32.0, 0.5);

                ui.set_clip_rect(modal_rect);
                let inner = modal_rect.shrink(20.0);

                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    // Title Bar
                    ui.horizontal(|ui| {
                        glyphs::draw(ui, ui.cursor().left_top() + vec2(12.0, 12.0), 22.0, glyphs::DEVICES, app.accent_color());
                        ui.add_space(28.0);
                        ui.label(egui::RichText::new("Connect to a device").font(theme::bold(18.0)).color(theme::text()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, icon::X, 16.0, "Close", false).clicked() {
                                app.devices_open = false;
                            }
                        });
                    });
                    ui.add_space(12.0);

                    egui::ScrollArea::vertical().id_salt("devices-modal-scroll").auto_shrink([false, false]).show(ui, |ui| {
                        // 1. Current Playback Device: Desktop Windows
                        ui.label(egui::RichText::new("Current playback device").font(theme::bold(13.0)).color(theme::text_dim()));
                        ui.add_space(6.0);

                        let (cur_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
                        ui.painter().rect_filled(cur_rect, 10.0, theme::glass(0.08));
                        ui.painter().rect_stroke(cur_rect, 10.0, egui::Stroke::new(1.5, app.accent_color()), egui::StrokeKind::Inside);

                        let icon_center = pos2(cur_rect.left() + 26.0, cur_rect.center().y);
                        glyphs::draw(ui, icon_center, 22.0, glyphs::DEVICES, app.accent_color());

                        ui.painter().text(
                            pos2(cur_rect.left() + 52.0, cur_rect.top() + 10.0),
                            Align2::LEFT_TOP,
                            "This computer (Windows Audio)",
                            theme::bold(14.0),
                            theme::text(),
                        );
                        let dot_center = pos2(cur_rect.left() + 58.0, cur_rect.top() + 35.0);
                        ui.painter().circle_filled(dot_center, 3.5, app.accent_color());
                        ui.painter().text(
                            pos2(cur_rect.left() + 68.0, cur_rect.top() + 29.0),
                            Align2::LEFT_TOP,
                            "Active BitChord output",
                            theme::semibold(12.0),
                            app.accent_color(),
                        );

                        ui.add_space(14.0);

                        // 2. BitChord Connect (Android App on LAN)
                        let snap = app.connect.snapshot.lock().unwrap().clone();
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("BitChord Connect (Android App)").font(theme::bold(13.0)).color(theme::text_dim()));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if snap.scanning {
                                    ui.spinner();
                                } else if super::widgets::pill(ui, "Scan", Some(icon::ROTATE_CW), false).clicked() {
                                    app.connect.scan();
                                }
                            });
                        });
                        ui.add_space(6.0);

                        if let Some(p) = &snap.pairing {
                            egui::Frame::new()
                                .fill(theme::glass(0.10))
                                .corner_radius(10.0)
                                .inner_margin(12.0)
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(format!("Pairing with {}", p.name)).font(theme::bold(13.5)).color(theme::text()));
                                    ui.add_space(4.0);
                                    if let Some(code) = &p.code {
                                        let spaced = format!("{} {}", &code[..3.min(code.len())], &code[3.min(code.len())..]);
                                        ui.label(egui::RichText::new(spaced).font(theme::bold(26.0)).color(app.accent_color()));
                                        ui.label(egui::RichText::new(&p.status).font(theme::regular(12.0)).color(theme::text_dim()));
                                    } else if let Some(err) = &p.error {
                                        ui.label(egui::RichText::new(err).font(theme::regular(12.0)).color(Color32::from_rgb(248, 113, 113)));
                                    } else {
                                        ui.label(egui::RichText::new(&p.status).font(theme::regular(12.0)).color(theme::text_dim()));
                                    }
                                });
                            ui.add_space(8.0);
                        }

                        if snap.devices.is_empty() {
                            ui.label(egui::RichText::new("No BitChord phones found yet. Open BitChord on your phone on the same Wi-Fi and click Scan.")
                                .font(theme::regular(12.0))
                                .color(theme::text_faint()));
                        } else {
                            for dev in &snap.devices {
                                egui::Frame::new()
                                    .fill(theme::glass(if dev.connected { 0.11 } else { 0.05 }))
                                    .stroke(egui::Stroke::new(1.0, if dev.connected { app.accent_color() } else { theme::glass(0.10) }))
                                    .corner_radius(10.0)
                                    .inner_margin(10.0)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.label(egui::RichText::new(&dev.name).font(theme::semibold(13.5)).color(theme::text()));
                                                let sub = if dev.connected {
                                                    if let Some(st) = &dev.state
                                                        && let Some(tr) = &st.track
                                                    {
                                                        format!("Connected · {}", tr.title)
                                                    } else {
                                                        "Connected · Ready".to_owned()
                                                    }
                                                } else if dev.paired {
                                                    format!("Paired · {}:{}", dev.host, dev.port)
                                                } else {
                                                    format!("Nearby ({}) · {}:{}", dev.via, dev.host, dev.port)
                                                };
                                                ui.label(egui::RichText::new(sub).font(theme::regular(11.5)).color(theme::text_dim()));
                                            });
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if dev.connected {
                                                    if super::widgets::pill(ui, "Disconnect", None, false).clicked() {
                                                        app.connect.disconnect();
                                                    }
                                                    if super::widgets::pill(ui, "Hand off", Some(icon::PLAY), true).clicked() {
                                                        app.actions.push(super::Action::ConnectHandoffToPhone);
                                                    }
                                                } else if dev.paired {
                                                    if super::widgets::pill(ui, "Forget", None, false).clicked() {
                                                        app.connect.forget(dev.id.clone());
                                                    }
                                                    if super::widgets::pill(ui, "Connect", None, true).clicked() {
                                                        app.connect.connect(dev.id.clone());
                                                    }
                                                } else if super::widgets::pill(ui, "Pair", None, true).clicked() {
                                                    app.connect.pair(dev.host.clone(), dev.port, dev.name.clone());
                                                }
                                            });
                                        });
                                    });
                                ui.add_space(6.0);
                            }
                        }

                        // Optional direct IP connect for routers that block mDNS
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut app.connect_manual_ip)
                                    .hint_text("Phone IP (e.g. 192.168.1.50)")
                                    .desired_width(220.0),
                            );
                            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let ip = app.connect_manual_ip.trim().to_owned();
                            if (super::widgets::pill(ui, "Pair IP", None, false).clicked() || enter) && !ip.is_empty() {
                                let (host, port) = if let Some((h, p)) = ip.rsplit_once(':') {
                                    (h.to_owned(), p.parse().unwrap_or(crate::connect::CONNECT_DEFAULT_PORT))
                                } else {
                                    (ip.clone(), crate::connect::CONNECT_DEFAULT_PORT)
                                };
                                app.connect.pair(host, port, ip);
                            }
                        });

                        ui.add_space(12.0);

                        // 3. Browser QR Remote Control (collapsed by default to keep the dialog clean)
                        ui.horizontal(|ui| {
                            let label = if app.devices_show_qr {
                                "Hide Browser QR Remote"
                            } else {
                                "Show Browser QR Remote"
                            };
                            if super::widgets::pill(ui, label, None, false).clicked() {
                                app.devices_show_qr = !app.devices_show_qr;
                            }
                        });

                        if app.devices_show_qr {
                            ui.add_space(8.0);
                            let (remote_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 200.0), Sense::hover());
                            ui.painter().rect_filled(remote_rect, 12.0, theme::panel(0.4));
                            ui.painter().rect_stroke(remote_rect, 12.0, egui::Stroke::new(1.0, theme::glass(0.1)), egui::StrokeKind::Inside);

                            let r_inner = remote_rect.shrink(14.0);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(r_inner), |ui| {
                                ui.label(egui::RichText::new("Scan with your phone camera for the web remote:")
                                    .font(theme::regular(12.0))
                                    .color(theme::text_dim()));
                                ui.add_space(8.0);

                            let url = if let Some(srv) = &app.remote_server {
                                srv.local_url()
                            } else {
                                "http://127.0.0.1:8420".to_string()
                            };

                            if app.remote_qr.is_none() {
                                let png_bytes = if let Some(srv) = &app.remote_server {
                                    srv.qr_png()
                                } else {
                                    crate::remote::generate_qr_png_bytes(&url)
                                };
                                if let Some(png) = png_bytes
                                    && let Ok(img) = image::load_from_memory(png.as_slice())
                                {
                                    let img = img.into_rgba8();
                                    let ci = egui::ColorImage::from_rgba_unmultiplied(
                                        [img.width() as usize, img.height() as usize],
                                        img.as_raw(),
                                    );
                                    app.remote_qr = Some(ctx.load_texture("remote-qr", ci, egui::TextureOptions::LINEAR));
                                }
                            }

                            ui.horizontal(|ui| {
                                if let Some(tex) = &app.remote_qr {
                                    let (img_rect, _) = ui.allocate_exact_size(vec2(116.0, 116.0), Sense::hover());
                                    ui.painter().rect_filled(img_rect, 8.0, Color32::WHITE);
                                    ui.painter().image(tex.id(), img_rect.shrink(4.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                                }

                                ui.add_space(10.0);
                                ui.vertical(|ui| {
                                    ui.label(egui::RichText::new("Local Wi-Fi link:").font(theme::semibold(12.0)).color(theme::text()));
                                    ui.add_space(2.0);
                                    let link_resp = ui.link(egui::RichText::new(&url).font(egui::FontId::monospace(12.0)).color(app.accent_color()));
                                    if link_resp.clicked() {
                                        ui.ctx().copy_text(url.clone());
                                        app.toast(format!("Link copied: {}", url));
                                    }
                                    ui.add_space(8.0);
                                    if super::widgets::pill(ui, "Copy link", Some(icon::COPY), false).clicked() {
                                        ui.ctx().copy_text(url.clone());
                                        app.toast("Remote URL copied to clipboard!".to_string());
                                    }
                                });
                            });
                        });
                        }
                    });
                });
            });
        });
}
