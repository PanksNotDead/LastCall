package app.lastcall.admin;

import android.util.Base64;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;
import org.json.JSONObject;

/** Запросы к серверу. Сертификат у сервера свой, поэтому доверяем только отпечатку из ссылки владельца. */
final class Api {
    final String host;
    private final String secret, print;

    Api(String link) throws Exception {
        String s = link.trim();
        if (!s.startsWith("lastcalladmin://")) throw new Exception("Это не ссылка владельца lastcalladmin://");
        JSONObject j;
        try { j = new JSONObject(new String(Base64.decode(s.substring(16), Base64.URL_SAFE | Base64.NO_PADDING), StandardCharsets.UTF_8)); } catch (Exception e) { throw new Exception("Ссылка скопирована не полностью"); }
        host = j.getString("h");
        secret = j.getString("s");
        print = j.getString("f");
    }

    Object call(JSONObject body) throws Exception {
        SSLContext ssl = SSLContext.getInstance("TLS");
        ssl.init(null, new TrustManager[]{new Pin(print)}, null);
        HttpsURLConnection c = (HttpsURLConnection) new URL("https://" + host + "/").openConnection();
        try {
            c.setSSLSocketFactory(ssl.getSocketFactory());
            c.setHostnameVerifier((h, s) -> true); // подлинность уже доказана отпечатком
            c.setConnectTimeout(10_000);
            c.setReadTimeout(20_000);
            c.setDoOutput(true);
            c.setRequestProperty("Authorization", "Bearer " + secret);
            c.setRequestProperty("Connection", "close");
            byte[] b = body.toString().getBytes(StandardCharsets.UTF_8);
            c.setFixedLengthStreamingMode(b.length);
            c.getOutputStream().write(b);
            InputStream in = c.getResponseCode() == 200 ? c.getInputStream() : c.getErrorStream();
            JSONObject r = new JSONObject(new String(all(in), StandardCharsets.UTF_8));
            if (r.has("error")) throw new Exception(r.getString("error"));
            return r.get("ok");
        } catch (IOException e) { throw new Exception(e.getCause() instanceof CertificateException ? "Сертификат сервера не совпадает со ссылкой владельца" : "Нет связи с сервером " + host); }
        finally { c.disconnect(); }
    }
    static byte[] all(InputStream in) throws IOException {
        ByteArrayOutputStream o = new ByteArrayOutputStream();
        byte[] b = new byte[16384];
        for (int n; (n = in.read(b)) > 0; ) o.write(b, 0, n);
        return o.toByteArray();
    }

    private static final class Pin implements X509TrustManager {
        private final String want;
        Pin(String want) { this.want = want; }
        @Override public void checkClientTrusted(X509Certificate[] c, String a) throws CertificateException { throw new CertificateException(); }
        @Override public void checkServerTrusted(X509Certificate[] c, String a) throws CertificateException {
            try {
                StringBuilder s = new StringBuilder();
                for (byte b : MessageDigest.getInstance("SHA-256").digest(c[0].getEncoded())) s.append(String.format("%02x", b));
                if (!s.toString().equals(want)) throw new CertificateException("отпечаток");
            } catch (java.security.NoSuchAlgorithmException e) { throw new CertificateException(e); }
        }
        @Override public X509Certificate[] getAcceptedIssuers() { return new X509Certificate[0]; }
    }
}
