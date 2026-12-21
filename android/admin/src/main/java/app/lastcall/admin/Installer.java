package app.lastcall.admin;

import android.content.Context;
import com.jcraft.jsch.ChannelExec;
import com.jcraft.jsch.ChannelSftp;
import com.jcraft.jsch.JSch;
import com.jcraft.jsch.JSchException;
import com.jcraft.jsch.Session;
import com.jcraft.jsch.UserInfo;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.function.Consumer;
import java.util.function.Predicate;

/** Ставит сервер на VPS по SSH. Пароль нигде не сохраняется. */
final class Installer {
    private Installer() {}

    /** @param trust получает отпечаток ключа VPS и решает, продолжать ли; пароль уходит только после согласия. */
    static String install(Context c, String host, int port, String user, String password, Predicate<String> trust, Consumer<String> log) throws Exception {
        JSch ssh = new JSch();
        Session s = ssh.getSession(user, host, port);
        s.setPassword(password);
        s.setConfig("PreferredAuthentications", "password,keyboard-interactive");
        s.setConfig("StrictHostKeyChecking", "ask");
        s.setUserInfo(new Ask(password, trust));
        s.setServerAliveInterval(15_000);
        log.accept("Подключаюсь к " + host);
        try { s.connect(20_000); } catch (JSchException e) {
            String m = String.valueOf(e.getMessage());
            throw new Exception(m.contains("Auth") ? "VPS не принял логин или пароль" : m.contains("reject") ? "Установка отменена" : "Не удалось подключиться по SSH: " + m);
        }
        String dir = "/tmp/lastcall-" + Long.toHexString(System.nanoTime());
        try {
            run(s, "mkdir -m 700 " + dir, null, x -> {});
            log.accept("Загружаю сервер");
            ChannelSftp f = (ChannelSftp) s.openChannel("sftp");
            f.connect(15_000);
            for (String n : new String[]{"lastcall-server", "install.sh"}) try (InputStream in = c.getAssets().open(n)) { f.put(in, dir + "/" + n); }
            f.disconnect();
            log.accept("Устанавливаю");
            String cmd = "sh " + dir + "/install.sh " + dir + "/lastcall-server " + host;
            boolean root = user.equals("root");
            String out = run(s, root ? cmd : "sudo -S -p '' " + cmd, root ? null : password + "\n", l -> { if (!l.startsWith("lastcalladmin://")) log.accept(l); });
            for (String l : out.split("\n")) if (l.startsWith("lastcalladmin://")) return l.trim();
            throw new Exception("Сервер установлен, но не прислал ссылку владельца");
        } finally {
            try { run(s, "rm -rf " + dir, null, x -> {}); } catch (Exception ignored) { }
            s.disconnect();
        }
    }
    private static String run(Session s, String cmd, String input, Consumer<String> line) throws Exception {
        ChannelExec e = (ChannelExec) s.openChannel("exec");
        e.setCommand(cmd + " 2>&1");
        InputStream in = e.getInputStream();
        OutputStream o = e.getOutputStream();
        e.connect(15_000);
        if (input != null) { o.write(input.getBytes(StandardCharsets.UTF_8)); o.flush(); }
        o.close();
        ByteArrayOutputStream all = new ByteArrayOutputStream(), cur = new ByteArrayOutputStream();
        for (int b; (b = in.read()) >= 0; ) { all.write(b); if (b == '\n') { line.accept(cur.toString("UTF-8")); cur.reset(); } else cur.write(b); }
        for (int i = 0; i < 50 && !e.isClosed(); i++) Thread.sleep(100);
        int code = e.getExitStatus();
        e.disconnect();
        String t = all.toString("UTF-8");
        if (code != 0) { int i = t.lastIndexOf("ОШИБКА: "); throw new Exception(i >= 0 ? t.substring(i + 8).trim() : "Команда на VPS завершилась с ошибкой " + code); }
        return t;
    }
    private static final class Ask implements UserInfo, com.jcraft.jsch.UIKeyboardInteractive {
        private final String password;
        private final Predicate<String> trust;
        Ask(String p, Predicate<String> t) { password = p; trust = t; }
        @Override public String getPassphrase() { return null; }
        @Override public String getPassword() { return password; }
        @Override public boolean promptPassword(String m) { return true; }
        @Override public boolean promptPassphrase(String m) { return false; }
        @Override public boolean promptYesNo(String m) { return trust.test(m); }
        @Override public void showMessage(String m) { }
        @Override public String[] promptKeyboardInteractive(String d, String n, String i, String[] p, boolean[] e) { String[] r = new String[p.length]; java.util.Arrays.fill(r, password); return r; }
    }
}
