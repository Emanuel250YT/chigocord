//! Shows the hCaptcha Discord asks for, so the person solves it, as on discord.com.
//!
//! hCaptcha only accepts Discord's site key on discord.com, so a small WebView2 window opens
//! `https://discord.com/robots.txt` (plain text, no content security policy) and swaps that page
//! for the widget. The answer comes back over the WebView's IPC channel; nothing else is read.
//!
//! The window lives in a child process (`chigocord --captcha`): a second window event loop next
//! to eframe's crashes on Windows, and this way the WebView's memory leaves with the child.

use std::io::{Read, Write};
use std::process::Stdio;

use serde::Deserialize;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Icon, WindowBuilder};
use tokio::io::AsyncWriteExt;
use wry::{WebContext, WebViewBuilder};

use crate::discord::props::user_agent;
use crate::discord::rest::CaptchaChallenge;

/// Starts the child process that shows the window.
pub const CHILD_FLAG: &str = "--captcha";
const HOST_PAGE: &str = "https://discord.com/robots.txt";

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum Message {
    Ready,
    Token(String),
    Expired,
    Error(String),
}

/// Opens the captcha window and waits for the answer. `None` if it was closed first.
pub async fn solve(challenge: &CaptchaChallenge) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let input = serde_json::to_vec(challenge).ok()?;
    let mut child = match tokio::process::Command::new(exe)
        .arg(CHILD_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            crate::cache::debug_log(&format!("captcha: could not start the window: {error}"));
            return None;
        }
    };
    let mut stdin = child.stdin.take()?;
    stdin.write_all(&input).await.ok()?;
    drop(stdin);
    let output = child.wait_with_output().await.ok()?;
    let stdout = String::from_utf8(output.stdout).ok()?;
    stdout.lines().find_map(|line| line.strip_prefix("token=")).map(str::to_owned)
}

/// The child side of `solve`: reads the challenge from stdin and prints `token=…` once solved.
pub fn child_main() {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    let Ok(challenge) = serde_json::from_str::<CaptchaChallenge>(&input) else { return };
    if let Some(token) = run(&challenge) {
        let mut stdout = std::io::stdout();
        let _ = writeln!(stdout, "token={token}");
        let _ = stdout.flush();
    }
}

/// `--captcha-test <sitekey>`: goes through `solve`, as a login would, and reports the outcome.
pub fn test(runtime: &tokio::runtime::Runtime, sitekey: &str) {
    let challenge = CaptchaChallenge { captcha_sitekey: sitekey.to_owned(), ..Default::default() };
    let token = runtime.block_on(solve(&challenge));
    println!("captcha window closed, token received: {}", token.is_some());
}

/// Runs the window on this process's main thread until it is solved or closed.
fn run(challenge: &CaptchaChallenge) -> Option<String> {
    let mut event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let icon = crate::icon();
    let window = WindowBuilder::new()
        .with_title("Chigocord · Verify you're human")
        .with_inner_size(LogicalSize::new(520.0, 700.0))
        .with_window_icon(Icon::from_rgba(icon.rgba, icon.width, icon.height).ok())
        .build(&event_loop)
        .ok()?;

    let mut context = WebContext::new(Some(crate::cache::data_dir().join("webview")));
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(HOST_PAGE)
        .with_user_agent(user_agent())
        .with_background_color((0x31, 0x33, 0x38, 0xff))
        .with_initialization_script_for_main_only(page_script(challenge), true)
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(request.body().clone());
        })
        .build(&window);
    let webview = match webview {
        Ok(webview) => webview,
        Err(error) => {
            crate::cache::debug_log(&format!("captcha: webview failed: {error}"));
            return None;
        }
    };

    let mut token = None;
    event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(raw) => match serde_json::from_str::<Message>(&raw) {
                Ok(Message::Token(value)) => {
                    token = Some(value);
                    *control_flow = ControlFlow::Exit;
                }
                Ok(Message::Error(error)) => crate::cache::debug_log(&format!("captcha: error {error}")),
                Ok(message) => crate::cache::debug_log(&format!("captcha: {message:?}")),
                Err(_) => {}
            },
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
    drop(webview);
    drop(window);
    token
}

/// Replaces the host page with the widget once it loads. Values are JSON-encoded, never pasted raw.
fn page_script(challenge: &CaptchaChallenge) -> String {
    let sitekey = serde_json::to_string(&challenge.captcha_sitekey).unwrap_or_else(|_| "\"\"".into());
    let rqdata = serde_json::to_string(&challenge.captcha_rqdata).unwrap_or_else(|_| "null".into());
    format!(
        r#"(() => {{
  if (location.origin + location.pathname !== "{HOST_PAGE}") return;
  const sitekey = {sitekey};
  const rqdata = {rqdata};
  const post = (kind, value) => window.ipc.postMessage(JSON.stringify(value === undefined ? {{ kind }} : {{ kind, value }}));
  const start = () => {{
    document.documentElement.innerHTML = `
      <head>
        <meta name="color-scheme" content="dark">
        <style>
          html, body {{ margin: 0; height: 100%; background: #313338; color: #dbdee1; font: 15px "Segoe UI", sans-serif; }}
          main {{ height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; text-align: center; padding: 0 32px; box-sizing: border-box; }}
          h1 {{ margin: 0; font-size: 22px; font-weight: 600; color: #f2f3f5; }}
          p {{ margin: 0 0 14px; color: #b5bac1; line-height: 1.4; }}
        </style>
      </head>
      <body>
        <main>
          <h1>Verify you're human</h1>
          <p>Discord asked for this before finishing the QR login. Once it's solved, this window closes on its own.</p>
          <div id="captcha"></div>
        </main>
      </body>`;
    document.title = "Verify you're human";
    window.chigocordCaptchaLoaded = () => {{
      const id = hcaptcha.render("captcha", {{
        sitekey,
        theme: "dark",
        callback: (token) => post("token", token),
        "expired-callback": () => post("expired"),
        "error-callback": (error) => post("error", String(error)),
      }});
      if (rqdata) hcaptcha.setData(id, {{ rqdata }});
      post("ready");
    }};
    const script = document.createElement("script");
    script.src = "https://js.hcaptcha.com/1/api.js?render=explicit&onload=chigocordCaptchaLoaded&recaptchacompat=off";
    script.async = true;
    script.onerror = () => post("error", "could not load hCaptcha");
    document.head.appendChild(script);
  }};
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
}})();"#
    )
}
