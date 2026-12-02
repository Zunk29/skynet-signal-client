use super::*;
use egui::{epaint::Shape, Pos2};
use reqwest::StatusCode;
use serde_json::{json, Value};

fn dashboard(ctx: &egui::Context, payload: Value) -> App {
    let mut app = App::new(ctx);
    app.connected = Some((
        Signal::new("https://signal.test").ok().unwrap(),
        Me {
            name: "Тестовый менеджер".into(),
            role: "manager".into(),
            manager_id: Some("9007199254740993".into()),
        },
    ));
    app.work = Some(serde_json::from_value(payload).unwrap());
    app.next_refresh = Instant::now() + REFRESH;
    app.next_upload = app.next_refresh;
    app
}

fn rendered_labels(ctx: &egui::Context, app: &mut App) -> Vec<(Pos2, String)> {
    render(ctx, app, Vec::new())
}

fn render(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> Vec<(Pos2, String)> {
    fn collect(shape: Shape, labels: &mut Vec<(Pos2, String)>) {
        match shape {
            Shape::Text(text) => labels.push((text.pos, text.galley.text().to_owned())),
            Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, labels);
                }
            }
            _ => {}
        }
    }

    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(1080.0, 900.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| app.draw(ctx),
    );
    let mut labels = Vec::new();
    for clipped in output.shapes {
        collect(clipped.shape, &mut labels);
    }
    labels
}

fn assert_kpi(labels: &[(Pos2, String)], title: &str, expected: &str) {
    let (position, _) = labels.iter().find(|(_, label)| label == title).unwrap();
    let (_, value) = labels
        .iter()
        .filter(|(candidate, _)| (position.x - candidate.x).abs() < 1.0 && position.y < candidate.y)
        .min_by(|(left, _), (right, _)| left.y.total_cmp(&right.y))
        .unwrap();
    assert_eq!(value, expected, "{title}");
}

fn assert_label(labels: &[(Pos2, String)], expected: &str) {
    assert!(
        labels.iter().any(|(_, label)| label == expected),
        "Expected {expected:?}; got {labels:?}"
    );
}

#[test]
fn login_button_rejects_an_http_origin_and_displays_the_error() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx);
    app.origin = "http://localhost".into();
    app.login = "test-manager".into();
    app.password = Zeroizing::new("test-password".into());

    let labels = rendered_labels(&ctx, &mut app);
    let (position, _) = labels.iter().find(|(_, label)| label == "Войти").unwrap();
    let pos = *position + Vec2::splat(3.0);
    for pressed in [true, false] {
        render(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }

    assert!(app.pending.task.is_none());
    assert_label(
        &rendered_labels(&ctx, &mut app),
        "Нужен HTTPS-адрес без логина, пути и параметров.",
    );
}

#[test]
fn dashboard_keeps_server_counts_distinct_and_does_not_replace_null_with_zero() {
    let ctx = egui::Context::default();
    let mut app = dashboard(&ctx, json!({"quality": null}));
    let titles = [
        "Диалоги с оценкой",
        "Проверено действий",
        "Выполнено действий",
    ];
    let labels = rendered_labels(&ctx, &mut app);
    for title in titles {
        assert_kpi(&labels, title, "—");
    }

    for (met, ratio, formatted) in [(0, 0.0, "0.0 %"), (5, 0.625, "62.5 %")] {
        app.work = Some(
            serde_json::from_value(json!({
                "quality": {
                    "reviewedDialogs": 3, "evaluated": 8, "met": met, "ratio": ratio,
                    "criteria": [{"label": "Приветствие", "met": met, "evaluated": 8}]
                }
            }))
            .unwrap(),
        );
        let labels = rendered_labels(&ctx, &mut app);
        for (title, value) in titles.into_iter().zip(["3", "8", &met.to_string()]) {
            assert_kpi(&labels, title, value);
        }
        assert_label(&labels, formatted);
        assert_label(&labels, &format!("Приветствие — {met} из 8"));
    }
}

#[test]
fn missing_ratio_shows_why_without_hiding_the_counts() {
    let ctx = egui::Context::default();
    let mut app = dashboard(
        &ctx,
        json!({
            "quality": {
                "reviewedDialogs": 3, "evaluated": 8, "met": 5, "ratio": null,
                "criteria": [], "reasonCode": "incompatible_rubrics"
            }
        }),
    );
    let labels = rendered_labels(&ctx, &mut app);
    assert_kpi(&labels, "Выполнено действий", "5");
    assert_label(
        &labels,
        "Доля не рассчитана. Версии методички несовместимы.",
    );
    assert!(!labels.iter().any(|(_, label)| label.ends_with('%')));
}

#[test]
fn closed_shift_identifies_which_location_and_date_the_statistics_belong_to() {
    let ctx = egui::Context::default();
    let mut app = dashboard(
        &ctx,
        json!({
            "workSession": {
                "id": "9007199254740994", "locationName": "Локация А", "endedAt": "2026-12-02T18:00:00+03:00"
            },
            "workDate": "2026-12-02"
        }),
    );
    let labels = rendered_labels(&ctx, &mut app);
    assert_label(&labels, "Нет открытой смены");
    assert_label(&labels, "Последняя смена: Локация А");
    assert_label(&labels, "Рабочий день 2026-12-02 · Москва");
    assert!(!labels
        .iter()
        .any(|(_, label)| label == "Включить автозапись"));

    app.work
        .as_mut()
        .unwrap()
        .work_session
        .as_mut()
        .unwrap()
        .ended_at = None;
    assert_eq!(app.open_session().unwrap().id, "9007199254740994");
    assert_label(&rendered_labels(&ctx, &mut app), "Включить автозапись");
}

#[test]
fn dashboard_labels_each_recording_status_including_unknown_values() {
    let ctx = egui::Context::default();
    let mut app = dashboard(&ctx, json!({}));
    let cases = [
        ("queued", "В очереди"),
        ("processing", "Обрабатывается"),
        ("completed", "Готово"),
        ("partial", "Частично"),
        ("failed", "Ошибка обработки"),
        ("new_status", "Статус недоступен"),
    ];
    app.jobs = cases
        .iter()
        .map(|(status, _)| Job {
            id: format!("job-{status}"),
            status: (*status).into(),
        })
        .collect();
    let labels = rendered_labels(&ctx, &mut app);
    for (status, label) in cases {
        assert_label(&labels, &format!("{label} · job-{status}"));
    }
}

#[test]
fn published_summary_keeps_its_date_coverage_and_text_during_new_calculation() {
    let ctx = egui::Context::default();
    let mut app = dashboard(
        &ctx,
        json!({
            "currentDailySummaryStatus": "pending",
            "lastPublishedDailySummaryAvailability": "available",
            "lastPublishedDailySummary": {
                "workDate": "2026-12-01", "coverage": "partial",
                "summaryText": "Серверный итог", "strengthsText": "Сильные стороны",
                "weaknessesText": "Зоны роста"
            }
        }),
    );
    let labels = rendered_labels(&ctx, &mut app);
    for expected in [
        "2026-12-01 · Частичный охват",
        "Серверный итог",
        "Сильные стороны",
        "Зоны роста",
        "Итог текущего дня готовится.",
    ] {
        assert_label(&labels, expected);
    }
}

#[test]
fn missing_summary_distinguishes_unpublished_unavailable_and_failed() {
    let ctx = egui::Context::default();
    for (availability, status, expected) in [
        ("not_published", None, "Итог пока не опубликован."),
        ("unavailable", None, "Опубликованный итог недоступен."),
        (
            "not_published",
            Some("failed"),
            "Не удалось сформировать итог текущего дня.",
        ),
    ] {
        let mut app = dashboard(
            &ctx,
            json!({
                "lastPublishedDailySummaryAvailability": availability,
                "currentDailySummaryStatus": status,
            }),
        );
        assert_label(&rendered_labels(&ctx, &mut app), expected);
    }
}

fn deliver(app: &mut App, update: Result<Update, Error>) {
    let (send, receive) = mpsc::channel();
    assert!(send.send(update).is_ok());
    app.pending.task = Some(receive);
    app.update_network();
}

#[test]
fn successful_refresh_clears_request_error_but_preserves_capture_warning() {
    let ctx = egui::Context::default();
    let mut app = dashboard(&ctx, json!({}));
    app.notice = Some("Микрофон остановлен".into());
    deliver(&mut app, Err(Error::Http(StatusCode::SERVICE_UNAVAILABLE)));
    assert!(app.work.is_some());
    assert!(matches!(
        app.request_error,
        Some(Error::Http(StatusCode::SERVICE_UNAVAILABLE))
    ));

    let work = app.work.take().unwrap();
    deliver(&mut app, Ok(Update::Work(work, Vec::new())));
    assert!(app.request_error.is_none());
    assert_eq!(app.notice.as_deref(), Some("Микрофон остановлен"));
}

#[test]
fn unauthorized_clears_old_user_data_but_forbidden_does_not_sign_out() {
    let ctx = egui::Context::default();
    let mut app = dashboard(&ctx, json!({}));
    app.jobs.push(Job {
        id: "job-1".into(),
        status: "queued".into(),
    });
    deliver(&mut app, Err(Error::Http(StatusCode::FORBIDDEN)));
    assert!(app.connected.is_some());

    deliver(&mut app, Err(Error::Http(StatusCode::UNAUTHORIZED)));
    assert!(app.connected.is_none());
    assert!(app.work.is_none());
    assert!(app.jobs.is_empty());
    assert!(matches!(
        app.request_error,
        Some(Error::Http(StatusCode::UNAUTHORIZED))
    ));
    let labels = rendered_labels(&ctx, &mut app);
    assert_label(&labels, "Вход в Signal");
    assert_label(&labels, "Вход не подтверждён или сессия завершена.");
    assert!(!labels.iter().any(|(_, label)| label.contains("job-1")));
    assert!(!labels.iter().any(|(_, label)| label == "Тестовый менеджер"));
}
