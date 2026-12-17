//! 启动自检，由 CI 在每个平台的真实 WebView 中运行。
//!
//! 验证正文能加载、图片可用、链接被拦截，以及脚本没有执行。

use std::{
    collections::HashMap,
    env, fs,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::mailview::{self, Access, Document, Image, Mailview, Source};

const LINK: &str = "https://example.com/self-test";

/// 1x1 透明 GIF。
const PIXEL: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

#[derive(Default)]
pub struct SelfTest {
    seen: Mutex<Vec<Access>>,
    active: AtomicBool,
}

/// 桌面端由环境变量开启；Android 由调试版的广播接收器创建标记文件。
pub fn enabled(data_dir: &Path) -> bool {
    env::var_os("MA_SELF_TEST").is_some() || data_dir.join("self-test").exists()
}

impl SelfTest {
    /// 自检进行中，链接只记录而不真正打开。
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn record(&self, access: Access) {
        if !self.is_active() {
            return;
        }
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(access);
    }

    pub fn publish_page(&self, view: &Mailview) -> (String, String) {
        self.active.store(true, Ordering::Relaxed);
        let id = mailview::new_token();
        let image = mailview::new_token();
        let link = mailview::new_token();
        let img = mailview::image_url(&id, &image);
        // 故意绕过净化，直接检验 WebView 与 CSP 这一层的防护。
        let html = format!(
            "<!doctype html><p>self test <a href=\"{href}\">link</a></p><img src=\"{img}\">\
             <script>new Image().src='{img}-inline-script'</script>\
             <script src=\"{img}-external-script\"></script>\
             <img src=\"data:,x\" onerror=\"new Image().src='{img}-handler'\">\
             <iframe src=\"{img}-frame\"></iframe>",
            href = mailview::link_url(&id, &link),
        );
        let document = Document {
            html,
            images: HashMap::from([(
                image,
                Source::Ready(Image {
                    content_type: "image/gif",
                    bytes: PIXEL.to_vec(),
                }),
            )]),
            links: LINK
                .parse()
                .map(|url| (link.clone(), url))
                .into_iter()
                .collect(),
        };
        view.publish(id.clone(), document);
        (mailview::document_url(&id), mailview::link_url(&id, &link))
    }

    pub fn verdict(&self, frontend_error: Option<String>) -> Result<(), String> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let failure = if let Some(error) = frontend_error {
            error
        } else if let Some(Access::Denied(path)) =
            seen.iter().find(|a| matches!(a, Access::Denied(_)))
        {
            format!("unexpected request: {path}")
        } else if !seen.contains(&Access::Document) {
            "document was not requested".into()
        } else if !seen.contains(&Access::Image) {
            "image was not requested".into()
        } else if !seen
            .iter()
            .any(|a| matches!(a, Access::Open(url) if url.as_str() == LINK))
        {
            "link was not intercepted".into()
        } else {
            return Ok(());
        };
        Err(format!("{failure}; seen: {seen:?}"))
    }
}

/// 输出结果。`MA_SELF_TEST` 的值是结果文件路径，
/// 因为 Windows 的窗口程序没有标准输出。
pub fn report(result: &Result<String, String>) {
    let line = match result {
        Ok(detail) => format!("SELF_TEST ok {detail}"),
        Err(error) => format!("SELF_TEST failed {error}"),
    };
    #[cfg(target_os = "android")]
    crate::android::log_line(&line);
    #[cfg(not(target_os = "android"))]
    println!("{line}");
    if let Some(path) = env::var_os("MA_SELF_TEST") {
        let _ = fs::write(path, line);
    }
}
