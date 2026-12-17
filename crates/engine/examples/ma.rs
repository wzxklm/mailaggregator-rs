//! 仅供开发使用的命令行，不开界面即可验证核心。
//!
//! 用法：`MA_DATA_DIR=/tmp/ma cargo run -p ma-engine --example ma -- <命令>`
//! 密码从标准输入读取，不放在参数里，以免留在命令历史中。

use std::{error::Error, path::PathBuf};

use ma_engine::{
    Draft, Engine, Event,
    ma_store::{AccountSettings, AuthKind, MessageQuery, Scope},
};

const USAGE: &str = "\
命令：
  discover <邮箱>               查找服务器设置
  add <邮箱>                    添加账号（有网页登录时优先使用）
  add-password <邮箱>           用密码或授权码添加账号
  accounts                      列出账号
  remove <账号>                 删除账号
  sync <账号>                   同步一次
  folders <账号>                列出文件夹
  list [文件夹]                 列出邮件，默认为统一收件箱
  show <邮件>                   显示正文
  send <账号> <收件人> <主题>   从标准输入读取正文并发送
  watch                         持续同步并显示事件";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let dir = std::env::var_os("MA_DATA_DIR").ok_or("请设置 MA_DATA_DIR")?;
    let keystore = || ma_engine::ma_store::os_keystore("io.github.wzxklm.mailaggregator.dev");
    let engine = Engine::open(&PathBuf::from(dir), keystore).await?;
    let result = run(&engine, &args).await;
    engine.shutdown().await;
    result
}

async fn run(engine: &Engine, args: &[&str]) -> Result<()> {
    match args {
        ["discover", email] => {
            let found = engine.discover(email, None).await?;
            println!("{found:#?}");
        }
        ["add", email] => add(engine, email, true).await?,
        ["add-password", email] => add(engine, email, false).await?,
        ["accounts"] => {
            for account in engine.accounts().await? {
                println!("{}\t{}", account.id, account.email);
            }
        }
        ["remove", id] => engine.delete_account(id.parse()?).await?,
        ["sync", id] => engine.sync_account(id.parse()?).await?,
        ["folders", id] => {
            for f in engine.folders(id.parse()?).await? {
                let role = f.role.map_or("", |role| role.as_str());
                println!("{}\t{}\t{role}\t未读 {}", f.id, f.path, f.unread);
            }
        }
        ["list"] => list(engine, Scope::Unified).await?,
        ["list", folder] => list(engine, Scope::Folder(folder.parse()?)).await?,
        ["show", id] => {
            let view = engine.open_message(id.parse()?).await?;
            println!("主题：{}", view.detail.info.subject);
            println!("{}", ma_engine::ma_mail::mime::html_text(&view.body.html));
            for file in view.detail.attachments {
                println!("附件 {}\t{}\t{} 字节", file.id, file.file_name, file.size);
            }
        }
        ["send", account, to, subject] => {
            let draft = Draft {
                account_id: account.parse()?,
                to: (*to).to_owned(),
                cc: String::new(),
                bcc: String::new(),
                subject: (*subject).to_owned(),
                text: std::io::read_to_string(std::io::stdin())?,
                quote: None,
                language: Default::default(),
                forwarded: Vec::new(),
            };
            println!("{:?}", engine.send(draft, Vec::new()).await?);
        }
        ["watch"] => {
            let mut events = engine.subscribe();
            engine.set_live(true);
            loop {
                match events.recv().await? {
                    Event::NewMail { messages, .. } => {
                        for mail in messages {
                            println!("新邮件 {}\t{}", mail.id, mail.subject);
                        }
                    }
                    event => println!("{event:?}"),
                }
            }
        }
        _ => println!("{USAGE}"),
    }
    Ok(())
}

async fn add(engine: &Engine, email: &str, allow_oauth: bool) -> Result<()> {
    let found = engine
        .discover(email, None)
        .await?
        .ok_or("找不到服务器设置")?;
    if found.servers.needs_confirmation {
        return Err("服务器设置来自不可信的来源，请在应用中核对后添加".into());
    }
    let provider = found.oauth.filter(|_| allow_oauth);
    let settings = AccountSettings {
        display_name: None,
        user: found.servers.user,
        imap: found.servers.imap,
        smtp: found.servers.smtp.ok_or("找不到发信服务器")?,
        auth: match &provider {
            Some(provider) => AuthKind::Oauth {
                provider: provider.id.clone(),
            },
            None => AuthKind::Password,
        },
        proxy: None,
        enabled: true,
        use_idle: true,
    };
    let account = if provider.is_some() {
        engine
            .add_with_oauth(email, settings, |url| println!("请在浏览器中打开：\n{url}"))
            .await?
    } else {
        eprintln!("请输入密码：");
        let mut password = String::new();
        std::io::stdin().read_line(&mut password)?;
        let password = password.trim_end_matches(['\r', '\n']).to_owned();
        engine
            .add_with_password(email, settings, password.into())
            .await?
    };
    println!("已添加账号 {}", account.id);
    Ok(())
}

async fn list(engine: &Engine, scope: Scope) -> Result<()> {
    let query = MessageQuery {
        scope,
        unread_only: false,
        flagged_only: false,
        before: None,
        limit: 50,
    };
    for mail in engine.messages(query).await? {
        let mark = if mail.is_read { ' ' } else { '*' };
        println!("{}{mark}\t{}\t{}", mail.id, mail.from.address, mail.subject);
    }
    Ok(())
}
