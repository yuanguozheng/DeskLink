#include <android/native_window_jni.h>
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

JNIEXPORT jboolean JNICALL Java_org_desklink_Preview_draw(
    JNIEnv *env, jclass klass, jobject surface, jobject scratch, jint w, jint h,
    jint sw, jint sh, jobject y, jint sy, jobject u, jint su, jobject v,
    jint sv, jboolean hd, jboolean full) {
  if (w <= 0 || h <= 0 || w > sw || h > sh || sw > 16384 || sh > 16384 ||
      ((w | h | sw | sh) & 1))
    return JNI_FALSE;
  const uint8_t *py = plane(env, y, sy, sw, sh),
                *pu = plane(env, u, su, sw / 2, sh / 2),
                *pv = plane(env, v, sv, sw / 2, sh / 2);
  if (!py || !pu || !pv)
    return JNI_FALSE;
  // 先缩小 YUV 再转换到窗口的行跨度，避免构造整张 4K RGBA 中间图。
  if (sw != w || sh != h) {
    int size = w * h;
    uint8_t *tmp = (*env)->GetDirectBufferAddress(env, scratch);
    if (!tmp || (*env)->GetDirectBufferCapacity(env, scratch) < size + size / 2)
      return JNI_FALSE;
    if (I420Scale(py, sy, pu, su, pv, sv, sw, sh, tmp, w, tmp + size, w / 2,
                  tmp + size + size / 4, w / 2, w, h,
                  (sw == 4 * w && sh == 4 * h) ? kFilterBox : kFilterBilinear))
      return JNI_FALSE;
    py = tmp;
    pu = tmp + size;
    pv = pu + size / 4;
    sy = w;
    su = sv = w / 2;
  }
  ANativeWindow *win = ANativeWindow_fromSurface(env, surface);
  if (!win)
    return JNI_FALSE;
  ANativeWindow_Buffer out;
  int rc = ANativeWindow_lock(win, &out, NULL);
  if (rc == 0) {
    rc = -1;
    if (out.width == w && out.height == h && out.stride >= w &&
        out.format == WINDOW_FORMAT_RGBA_8888) {
      // 小端 RGBA 对应 libyuv 的 ABGR，交换色度平面和转换矩阵。
      const struct YuvConstants *matrix =
          hd ? (full ? &kYvuF709Constants : &kYvuH709Constants)
             : (full ? &kYvuJPEGConstants : &kYvuI601Constants);
      rc = I420ToARGBMatrix(py, sy, pv, sv, pu, su, out.bits, out.stride * 4,
                            matrix, w, h);
    }
    if (ANativeWindow_unlockAndPost(win) != 0)
      rc = -1;
  }
  ANativeWindow_release(win);
  return rc == 0;
}
