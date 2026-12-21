//! `cmux canvas …` (Mac `canvas.*`, docs/cli-contract.md): reads and edits
//! the shared `canvas` projection the app renders, then asks the app to
//! reload it.

use crate::{Ctx, FRONTEND, R, opt};
use cmux_linux_core::canvas::{CanvasState, Frame};
use cmux_linux_core::model::Tree;
use serde_json::{Value, json};
use std::collections::HashMap;

fn load(ctx: &mut Ctx) -> R<(u64, HashMap<String, CanvasState>)> {
    let cur = ctx.call("get-frontend-projection", json!({"frontend": FRONTEND, "scope": "shared", "subject_key": "canvas"}))?;
    let map = serde_json::from_value(cur["projection"].clone()).unwrap_or_default();
    Ok((cur["projection_revision"].as_u64().unwrap_or(0), map))
}

fn save(ctx: &mut Ctx, key: &str, f: impl Fn(&mut CanvasState) -> R<()>) -> R<CanvasState> {
    for attempt in 0..6 {
        let (rev, mut map) = load(ctx)?;
        let st = map.entry(key.to_string()).or_default();
        f(st)?;
        let out = st.clone();
        let mut req = json!({"frontend": FRONTEND, "scope": "shared", "subject_key": "canvas", "schema_version": 1,
            "projection": map, "origin": "cmux-cli", "mutation_id": format!("canvas-cli-{}-{rev}-{attempt}", std::process::id())});
        if rev > 0 {
            req["expected_projection_revision"] = json!(rev);
        }
        if ctx.call("put-frontend-projection", req).is_ok() {
            ctx.app("canvas-reload", "");
            return Ok(out);
        }
    }
    Err("could not save the canvas layout".into())
}

fn num(a: &mut Vec<String>, name: &str) -> R<f64> {
    opt(a, name).ok_or(format!("{name} is required"))?.parse().map_err(|_| format!("{name} must be a number"))
}

pub fn run(ctx: &mut Ctx, a: &mut Vec<String>) -> R<()> {
    let sub = if a.is_empty() { "info".to_string() } else { a.remove(0).to_lowercase() };
    let ws_h = opt(a, "--workspace");
    let surface_h = opt(a, "--surface");
    let tree_v = ctx.tree()?;
    let tree = Tree::from_value(&tree_v).map_err(|e| e.to_string())?;
    // The workspace: --workspace, else the one owning the named surface, else the selected one.
    let surface_arg = surface_h.or_else(|| a.iter().find(|x| !x.starts_with("--")).cloned());
    let surface: Option<u64> = surface_arg.as_deref().and_then(|s| s.trim_start_matches("surface:").parse().ok());
    let ws_key = if ws_h.is_some() {
        ctx.resolve_ws(&tree_v, ws_h.as_deref())?["key"].as_str().unwrap_or_default().to_string()
    } else if let Some((w, ..)) = surface.and_then(|s| tree.locate_surface(s)) {
        w.key.clone()
    } else {
        ctx.resolve_ws(&tree_v, None)?["key"].as_str().unwrap_or_default().to_string()
    };
    let ws = tree.workspace(&ws_key).ok_or("workspace not found")?;
    let ws_ref = format!("workspace:{}", ws.id);
    let (_, map) = load(ctx)?;
    let state = map.get(&ws_key).cloned().unwrap_or_default();
    let need_canvas = |s: &CanvasState| if s.canvas { Ok(()) } else { Err("Workspace is not in canvas layout (run canvas mode canvas first)".to_string()) };
    let pane_of = |s: Option<u64>| -> R<u64> {
        let s = s.ok_or("a surface is required")?;
        tree.locate_surface(s).filter(|(w, ..)| w.key == ws_key).map(|(_, _, p, _)| p.id).ok_or_else(|| format!("Canvas pane not found (surface:{s})"))
    };
    let reply = |ctx: &Ctx, st: &CanvasState, extra: Value| {
        let mut v = json!({"mode": if st.canvas { "canvas" } else { "splits" }, "workspace_ref": ws_ref});
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        ctx.print_ok(v, format!("OK {ws_ref}"));
    };
    match sub.as_str() {
        "info" => {
            let sc = ws.main_screen();
            let panes: Vec<Value> = state
                .order
                .iter()
                .filter_map(|p| {
                    let pane = sc?.pane(*p)?;
                    let f = state.frame(*p)?;
                    let tabs: Vec<String> = pane.tabs.iter().map(|t| format!("surface:{}", t.surface)).collect();
                    let sel = pane.tabs.get(pane.active_tab).map(|t| format!("surface:{}", t.surface));
                    Some(json!({"pane_ref": format!("pane:{p}"), "x": f.x, "y": f.y, "width": f.w, "height": f.h,
                        "focused": sc?.active_pane == Some(*p), "surfaces": tabs, "selected": sel}))
                })
                .collect();
            reply(ctx, &state, json!({"panes": panes}));
        }
        "mode" => {
            let m = a.iter().find(|x| !x.starts_with("--")).map(|x| x.to_lowercase()).ok_or("usage: cmux canvas mode canvas|splits|toggle")?;
            let on = match m.as_str() {
                "canvas" => true,
                "splits" => false,
                "toggle" => !state.canvas,
                _ => return Err("usage: cmux canvas mode canvas|splits|toggle".into()),
            };
            let st = save(ctx, &ws_key, |s| {
                s.canvas = on;
                Ok(())
            })?;
            reply(ctx, &st, json!({}));
        }
        "set-frame" => {
            need_canvas(&state)?;
            let pane = pane_of(surface)?;
            let f = Frame { x: num(a, "--x")?, y: num(a, "--y")?, w: num(a, "--width")?, h: num(a, "--height")? };
            if f.w <= 0.0 || f.h <= 0.0 {
                return Err("width and height must be positive".into());
            }
            let st = save(ctx, &ws_key, |s| {
                s.set(pane, f);
                Ok(())
            })?;
            reply(ctx, &st, json!({}));
        }
        "align" => {
            need_canvas(&state)?;
            let cmd = a.iter().find(|x| !x.starts_with("--")).map(|x| x.to_lowercase()).ok_or("usage: cmux canvas align <command>")?;
            let st = save(ctx, &ws_key, |s| s.align(&cmd))?;
            reply(ctx, &st, json!({}));
        }
        "reveal" => {
            need_canvas(&state)?;
            let pane = match surface {
                Some(_) => pane_of(surface)?,
                None => ws.main_screen().and_then(|s| s.active_pane).ok_or("No focused pane to target (pass surface_id)")?,
            };
            ctx.app("canvas-reveal", &pane.to_string());
            reply(ctx, &state, json!({}));
        }
        "new-pane" => {
            need_canvas(&state)?;
            let kind = opt(a, "--type").unwrap_or_else(|| "terminal".into()).to_lowercase();
            let sc = ws.main_screen().ok_or("workspace has no panes")?;
            let from = sc.active_pane.or(sc.pane_order().first().copied()).ok_or("workspace has no panes")?;
            let v = ctx.call("split", json!({"pane": from, "dir": "right"}))?;
            let mut s = v["surface"].clone();
            if kind == "browser" {
                let t2 = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
                if let Some((_, _, p, i)) = s.as_u64().and_then(|x| t2.locate_surface(x)) {
                    let (np, tid) = (p.id, p.tabs[i].terminal_id.clone());
                    let b = ctx.call("new-browser-tab", json!({"pane": np, "url": "about:blank"}))?;
                    let _ = ctx.call("close-surface", json!({"surface": s}));
                    if let Some(t) = tid {
                        let _ = ctx.call("close-terminal", json!({"terminal_id": t}));
                    }
                    s = b["surface"].clone();
                }
            } else if kind != "terminal" {
                return Err(format!("unsupported pane type on Linux: {kind} (terminal or browser)"));
            }
            ctx.app("canvas-reload", "");
            ctx.print_ok(json!({"mode": "canvas", "surface_ref": format!("surface:{s}"), "surface_id": s}), format!("OK surface:{s}"));
        }
        "zoom" | "overview" | "set-viewport" | "join" | "break" | "select-tab" => {
            return Err(format!("canvas {sub} is not available on Linux yet"));
        }
        o => return Err(format!("unknown canvas command: {o}")),
    }
    Ok(())
}
