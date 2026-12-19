#include <dlfcn.h>
#include <stdbool.h>
#include <android/hardware_buffer_jni.h>
#include <jni.h>
#include <libyuv/convert_argb.h>
#include <libyuv/scale.h>

// 仅接受当前位置开始的连续 8 位平面。最后一行允许没有尾部填充。
static const uint8_t *plane(JNIEnv *env, jobject buf, int stride, int width,
                            int height) {
  if (stride < width || (*env)->GetDirectBufferCapacity(env, buf) <
                            (int64_t)(height - 1) * stride + width)
    return NULL;
  return (*env)->GetDirectBufferAddress(env, buf);
}

JNIEXPORT jboolean JNICALL Java_org_desklink_Preview_scale(
    JNIEnv *env, jclass klass, jobject scratch, jint w, jint h, jint sw,
    jint sh, jobject y, jint sy, jobject u, jint su, jobject v, jint sv) {
  if (w <= 0 || h <= 0 || w > sw || h > sh || sw > 16384 || sh > 16384 ||
      ((w | h | sw | sh) & 1))
    return JNI_FALSE;
  const uint8_t *py = plane(env, y, sy, sw, sh),
                *pu = plane(env, u, su, sw / 2, sh / 2),
                *pv = plane(env, v, sv, sw / 2, sh / 2);
  if (!py || !pu || !pv)
    return JNI_FALSE;
  // 先缩小 YUV 再转换到窗口的行跨度，避免构造整张 4K RGBA 中间图。
  int size = w * h;
  uint8_t *tmp = (*env)->GetDirectBufferAddress(env, scratch);
  if (!tmp || (*env)->GetDirectBufferCapacity(env, scratch) < size + size / 2)
    return JNI_FALSE;
  if (I420Scale(py, sy, pu, su, pv, sv, sw, sh, tmp, w, tmp + size, w / 2,
                tmp + size + size / 4, w / 2, w, h,
                (sw == 4 * w && sh == 4 * h) ? kFilterBox : kFilterBilinear))
    return JNI_FALSE;
  return JNI_TRUE;
}

JNIEXPORT jboolean JNICALL Java_org_desklink_Preview_draw(
    JNIEnv *env, jclass klass, jobject surface, jint w, jint h, jobject y,
    jint sy, jobject u, jint su, jobject v, jint sv, jboolean hd,
    jboolean full) {
  if (w <= 0 || h <= 0 || w > 16384 || h > 16384 || ((w | h) & 1))
    return JNI_FALSE;
  const uint8_t *py = plane(env, y, sy, w, h),
                *pu = plane(env, u, su, w / 2, h / 2),
                *pv = plane(env, v, sv, w / 2, h / 2);
  if (!py || !pu || !pv)
    return JNI_FALSE;
  AHardwareBuffer *buf = AHardwareBuffer_fromHardwareBuffer(env, surface);
  if (!buf)
    return JNI_FALSE;
  AHardwareBuffer_Desc desc;
  AHardwareBuffer_describe(buf, &desc);
  if (desc.width != w || desc.height != h || desc.stride < w ||
      desc.format != AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM)
    return JNI_FALSE;
  void *bits = NULL;
  if (AHardwareBuffer_lock(buf, AHARDWAREBUFFER_USAGE_CPU_WRITE_OFTEN, -1, NULL,
                           &bits) != 0)
    return JNI_FALSE;
  // 小端 RGBA 对应 libyuv 的 ABGR，交换色度平面和转换矩阵。
  const struct YuvConstants *matrix =
      hd ? (full ? &kYvuF709Constants : &kYvuH709Constants)
         : (full ? &kYvuJPEGConstants : &kYvuI601Constants);
  int rc = I420ToARGBMatrix(py, sy, pv, sv, pu, su, bits, desc.stride * 4,
                            matrix, w, h);
  return AHardwareBuffer_unlock(buf, NULL) == 0 && rc == 0;
}

typedef struct ASurfaceControl ASurfaceControl;
typedef struct ASurfaceTransaction ASurfaceTransaction;
extern void ASurfaceControl_release(ASurfaceControl *);
extern ASurfaceTransaction *ASurfaceTransaction_create(void);
extern void ASurfaceTransaction_setEnableBackPressure(ASurfaceTransaction *,
                                                      ASurfaceControl *, bool);
extern void ASurfaceTransaction_apply(ASurfaceTransaction *);
extern void ASurfaceTransaction_delete(ASurfaceTransaction *);
// 本地 NDK 的头文件只到 API 33，通过公开的 NDK 入口取得子图层的引用。
JNIEXPORT jboolean JNICALL Java_org_desklink_Preview_enableBackPressure(
    JNIEnv *env, jclass cls, jobject layer) {
  ASurfaceControl *(*get)(JNIEnv *, jobject) =
      dlsym(RTLD_DEFAULT, "ASurfaceControl_fromJava");
  if (!get)
    return JNI_FALSE;
  ASurfaceControl *sc = get(env, layer);
  if (!sc)
    return JNI_FALSE;
  // 保持提交顺序，三块缓冲区均在使用时由 Java 端限制等待。
  ASurfaceTransaction *t = ASurfaceTransaction_create();
  bool enabled = t != NULL;
  if (t) {
    ASurfaceTransaction_setEnableBackPressure(t, sc, 1);
    ASurfaceTransaction_apply(t);
    ASurfaceTransaction_delete(t);
  }
  ASurfaceControl_release(sc);
  return enabled;
}
