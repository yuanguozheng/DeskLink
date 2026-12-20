#include <jni.h>
#include <stdint.h>
#include <unistd.h>

extern void *dl_open(const uint8_t *, size_t, int, uint8_t);
extern void dl_send(void *, const uint8_t *, size_t);
extern void *dl_input_open(const void *);
extern void dl_input(const void *, jint, jint, jint, jint);
extern void dl_input_close(void *);
extern int dl_key_pending(const void *);
extern void dl_close(void *);
extern const uint8_t *dl_poll(void *, jint *);
#define API(name) JNIEXPORT JNICALL Java_org_desklink_Session_##name

jlong API(open)(JNIEnv *env, jclass cls, jbyteArray addr, jint flags,
                jint rate) {
  jbyte *p = (*env)->GetByteArrayElements(env, addr, NULL);
  if (!p)
    return 0;
  void *s =
      dl_open((uint8_t *)p, (*env)->GetArrayLength(env, addr), flags, rate);
  (*env)->ReleaseByteArrayElements(env, addr, p, JNI_ABORT);
  return (jlong)(intptr_t)s;
}
void API(send)(JNIEnv *env, jclass cls, jlong s, jbyteArray data) {
  jbyte *p = (*env)->GetByteArrayElements(env, data, NULL);
  if (!p)
    return;
  dl_send((void *)(intptr_t)s, (uint8_t *)p, (*env)->GetArrayLength(env, data));
  (*env)->ReleaseByteArrayElements(env, data, p, JNI_ABORT);
}
jobject API(poll)(JNIEnv *env, jclass cls, jlong s, jintArray meta) {
  jint m[7] = {0};
  const uint8_t *p = dl_poll((void *)(intptr_t)s, m);
  if (!p)
    return NULL;
  // 视频内存由 Rust 会话持有，仅当前轮 poll 期间有效。
  if (m[0] == 8) {
    (*env)->SetIntArrayRegion(env, meta, 0, 7, m);
    return (*env)->NewDirectByteBuffer(env, (void *)p, m[1]);
  }
  jbyteArray b = (*env)->NewByteArray(env, m[1]);
  if (!b) {
    if (m[0] == 1)
      close(m[2]);
    return NULL;
  }
  (*env)->SetIntArrayRegion(env, meta, 0, 7, m);
  if (m[1])
    (*env)->SetByteArrayRegion(env, b, 0, m[1], (const jbyte *)p);
  return b;
}
void API(close)(JNIEnv *env, jclass cls, jlong s) {
  dl_close((void *)(intptr_t)s);
}

jlong API(openInput)(JNIEnv *env, jclass cls, jlong s) {
  return (jlong)(intptr_t)dl_input_open((const void *)(intptr_t)s);
}
void API(dispatchInput)(JNIEnv *env, jclass cls, jlong tx, jint kind, jint x,
                        jint y, jboolean down) {
  dl_input((const void *)(intptr_t)tx, kind, x, y, down);
}
void API(closeInput)(JNIEnv *env, jclass cls, jlong tx) {
  dl_input_close((void *)(intptr_t)tx);
}

jboolean API(keyPending)(JNIEnv *env, jclass cls, jlong s) {
  return dl_key_pending((const void *)(intptr_t)s);
}

extern void dl_directory(const uint8_t *, size_t);
extern int dl_files(const uint8_t *, size_t);
jint API(directChannel)(JNIEnv *env, jclass cls, jbyteArray data, jboolean init) {
  jbyte *p = (*env)->GetByteArrayElements(env, data, NULL);
  if (!p) return -1;
  size_t n = (*env)->GetArrayLength(env, data);
  int fd = -1;
  if (init) dl_directory((const uint8_t *)p, n);
  else fd = dl_files((const uint8_t *)p, n);
  (*env)->ReleaseByteArrayElements(env, data, p, JNI_ABORT);
  return fd;
}

extern int dl_vault(const uint8_t *);
JNIEXPORT jboolean JNICALL Java_org_desklink_DeviceVault_install(JNIEnv *env, jclass cls, jbyteArray key) {
  if (!key || (*env)->GetArrayLength(env, key) != 32) return JNI_FALSE;
  jbyte *p = (*env)->GetByteArrayElements(env, key, NULL);
  if (!p) return JNI_FALSE;
  int ok = dl_vault((const uint8_t *)p);
  (*env)->ReleaseByteArrayElements(env, key, p, JNI_ABORT);
  return ok ? JNI_TRUE : JNI_FALSE;
}
