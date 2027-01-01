-- SOCKS5 代理的用户名。密码加密存放在 credentials 中。
ALTER TABLE accounts ADD COLUMN proxy_user TEXT;
