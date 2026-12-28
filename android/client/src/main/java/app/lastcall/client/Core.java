package app.lastcall.client;

/** Ядро на Rust. Описание — в client/src/jni.rs. */
final class Core {
    static { System.loadLibrary("lastcall"); }
    private Core() {}
    static native String newKey();
    static native String checkLink(String link);
    static native String start(String config);
    static native String next(int ms);
    static native void setTun(int fd);
    static native void networkChanged();
    static native void stop();
    /** false — ядро не запущено. */
    static native boolean download(String kind, String path);
    static native String vkLogin(String token, long uid, long expires);
}
