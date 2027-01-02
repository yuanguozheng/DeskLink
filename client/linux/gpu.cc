#define GL_GLEXT_PROTOTYPES
#include "video.h"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <algorithm>
#include <drm_fourcc.h>
extern "C" {
#include <libavutil/cpu.h>
#include <libavutil/hwcontext_drm.h>
}

#include "probe.h"

// Texture coordinates are in top-left desktop order. Reverse the row
// permutation before the band permutation, as in Rows::moves.
static const char *vertex = R"(#version 330 core
out vec2 pos;
void main(){
 vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
 gl_Position=vec4(2.*p-1.,0.,1.);
 pos=vec2(p.x,1.-p.y);
})";
static const char *fragment = R"(#version 330 core
in vec2 pos;
out vec4 color;
uniform sampler2D luma, chroma, redDiff;
uniform vec2 size;
uniform vec4 box;
uniform float shift;
uniform bool bands, planar, fullRange, hd;
void main(){
 vec2 p=pos*size;
 if(p.x>=box.x && p.x<box.z && p.y>=box.y && p.y<box.w){
   p.y+=shift;
   if(p.y>=box.w) p.y-=box.w-box.y;
 }
 if(bands) p.y=mod(p.y+floor(p.x*5./size.x)*(size.y/5.),size.y);
 vec2 uv=p/size;
 float y=texture(luma,uv).r;
 vec2 c=texture(chroma,uv).rg;
 if(planar) c.y=texture(redDiff,uv).r;
 c-=vec2(128./255.);
 if(!fullRange){y=(y-16./255.)*(255./219.);c*=255./224.;}
 vec3 delta=hd ? vec3(1.5748*c.y,-.187324*c.x-.468124*c.y,1.8556*c.x)
               : vec3(1.402*c.y,-.344136*c.x-.714136*c.y,1.772*c.x);
 color=vec4(y+delta,1.);
})";

static bool compile(unsigned program, unsigned kind, const char *code) {
  auto s = glCreateShader(kind);
  glShaderSource(s, 1, &code, nullptr);
  glCompileShader(s);
  int ok = 0;
  glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
  if (ok)
    glAttachShader(program, s);
  else {
    char log[1024] = {};
    glGetShaderInfoLog(s, sizeof(log), nullptr, log);
    std::fprintf(stderr, "linux_shader %s\n", log);
  }
  glDeleteShader(s);
  return ok;
}
static void textures(int n, unsigned *ids) {
  glGenTextures(n, ids);
  for (int i = 0; i < n; i++) {
    glBindTexture(GL_TEXTURE_2D, ids[i]);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
  }
}
bool Renderer::preferSlices() {
#if defined(__x86_64__)
  // On this iGPU the 4K VA surface import can block the GUI for a full
  // refresh. Eight CPU slices and a GPU YUV draw measured faster together.
  auto gpu = reinterpret_cast<const char *>(glGetString(GL_RENDERER));
  return gpu && std::strstr(gpu, "raphael_mendocino") &&
         av_cpu_count() >= 24 && __builtin_cpu_supports("avx512vnni");
#else
  return false;
#endif
}
bool Renderer::init() {
  program = glCreateProgram();
  if (!compile(program, GL_VERTEX_SHADER, vertex) ||
      !compile(program, GL_FRAGMENT_SHADER, fragment))
    return false;
  glLinkProgram(program);
  int ok = 0;
  glGetProgramiv(program, GL_LINK_STATUS, &ok);
  if (!ok)
    return false;
  glGenVertexArrays(1, &vao);
  textures(3, tex);
  textures(2, imported);
  const auto display = eglGetCurrentDisplay();
  auto ext = display == EGL_NO_DISPLAY
                 ? nullptr
                 : eglQueryString(display, EGL_EXTENSIONS);
  auto mode = std::getenv("DESKLINK_DMABUF");
  direct = (!mode || std::strcmp(mode, "0")) && ext &&
           std::strstr(ext, "EGL_EXT_image_dma_buf_import");
  modifiers =
      direct && std::strstr(ext, "EGL_EXT_image_dma_buf_import_modifiers");
  std::fprintf(stderr, "linux_gl renderer=%s dmabuf_available=%d\n",
               glGetString(GL_RENDERER), direct);
  return true;
}
void Renderer::retire(Use &use) {
  if (!use.fence)
    return;
  auto state =
      glClientWaitSync(use.fence, GL_SYNC_FLUSH_COMMANDS_BIT, 16000000);
  if (state == GL_TIMEOUT_EXPIRED || state == GL_WAIT_FAILED)
    glFinish();
  glDeleteSync(use.fence);
  use.fence = nullptr;
  use.frame.reset();
}
void Renderer::release() {
  for (auto &p : probes) {
    if (p.fence) glDeleteSync(p.fence);
    if (p.buffer) glDeleteBuffers(1, &p.buffer);
  }
  if (probeMissed) std::fprintf(stderr, "scene_probe missed=%u\n", probeMissed);
  for (auto &use : uses)
    retire(use);
  glDeleteTextures(3, tex);
  glDeleteTextures(2, imported);
  glDeleteVertexArrays(1, &vao);
  glDeleteProgram(program);
  *this = Renderer{};
}
bool Renderer::import(AVFrame *src) {
  static auto create = reinterpret_cast<PFNEGLCREATEIMAGEKHRPROC>(
      eglGetProcAddress("eglCreateImageKHR"));
  static auto destroy = reinterpret_cast<PFNEGLDESTROYIMAGEKHRPROC>(
      eglGetProcAddress("eglDestroyImageKHR"));
  using Bind = void (*)(GLenum, void *);
  static auto bind =
      reinterpret_cast<Bind>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
  Frame drm(av_frame_alloc());
  if (!create || !destroy || !bind || !drm)
    return false;
  drm->format = AV_PIX_FMT_DRM_PRIME;
  if (av_hwframe_map(drm.get(), src,
                     AV_HWFRAME_MAP_READ | AV_HWFRAME_MAP_DIRECT) < 0)
    return false;
  auto d = reinterpret_cast<const AVDRMFrameDescriptor *>(drm->data[0]);
  if (!d || d->nb_layers != 2 || d->layers[0].format != DRM_FORMAT_R8 ||
      d->layers[1].format != DRM_FORMAT_GR88)
    return false;
  auto display = eglGetCurrentDisplay();
  for (int i = 0; i < 2; i++) {
    const auto &layer = d->layers[i];
    const auto &p = layer.planes[0];
    if (layer.nb_planes != 1 || p.object_index < 0 ||
        p.object_index >= d->nb_objects)
      return false;
    const auto &obj = d->objects[p.object_index];
    EGLint attr[] = {EGL_WIDTH,
                     src->width >> i,
                     EGL_HEIGHT,
                     src->height >> i,
                     EGL_LINUX_DRM_FOURCC_EXT,
                     EGLint(layer.format),
                     EGL_DMA_BUF_PLANE0_FD_EXT,
                     obj.fd,
                     EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                     EGLint(p.offset),
                     EGL_DMA_BUF_PLANE0_PITCH_EXT,
                     EGLint(p.pitch),
                     EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                     EGLint(obj.format_modifier),
                     EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
                     EGLint(obj.format_modifier >> 32),
                     EGL_NONE};
    if (obj.format_modifier == DRM_FORMAT_MOD_INVALID || !modifiers) {
      if (!modifiers && obj.format_modifier != DRM_FORMAT_MOD_LINEAR &&
          obj.format_modifier != DRM_FORMAT_MOD_INVALID)
        return false;
      attr[12] = EGL_NONE;
    }
    auto image =
        create(display, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attr);
    if (!image)
      return false;
    glActiveTexture(GL_TEXTURE0 + i);
    glBindTexture(GL_TEXTURE_2D, imported[i]);
    bind(GL_TEXTURE_2D, image);
    destroy(display, image);
    if (glGetError() != GL_NO_ERROR)
      return false;
  }
  return true;
}

bool Renderer::upload(AVFrame *src) {
  const bool nv = src->format == AV_PIX_FMT_NV12;
  if (!nv && src->format != AV_PIX_FMT_YUV420P &&
      src->format != AV_PIX_FMT_YUVJ420P)
    return false;
  const bool recreate =
      width != src->width || height != src->height || format != src->format;
  glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
  for (int i = 0; i < (nv ? 2 : 3); i++) {
    const bool pair = i && nv;
    const int w = src->width >> (i != 0), h = src->height >> (i != 0);
    glActiveTexture(GL_TEXTURE0 + i);
    glBindTexture(GL_TEXTURE_2D, tex[i]);
    if (recreate)
      glTexImage2D(GL_TEXTURE_2D, 0, pair ? GL_RG8 : GL_R8, w, h, 0,
                   pair ? GL_RG : GL_RED, GL_UNSIGNED_BYTE, nullptr);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, src->linesize[i] >> (pair ? 1 : 0));
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, w, h, pair ? GL_RG : GL_RED,
                    GL_UNSIGNED_BYTE, src->data[i]);
  }
  glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
  glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
  width = src->width;
  height = src->height;
  format = src->format;
  return glGetError() == GL_NO_ERROR;
}

bool Renderer::draw(const Picture &pic, int x, int y, int w, int h) {
  AVFrame *f = pic.frame.get();
  if (!f || !program)
    return false;
  glDisable(GL_BLEND);
  glDisable(GL_DEPTH_TEST);
  glDisable(GL_SCISSOR_TEST);
  glClearColor(0, 0, 0, 1);
  glClear(GL_COLOR_BUFFER_BIT);
  glViewport(x, y, w, h);
  const bool hw = f->format == AV_PIX_FMT_VAAPI;
  Frame downloaded;
  bool mapped = false;
  if (hw && direct) {
    mapped = import(f);
    if (!mapped) {
      std::fprintf(stderr,
                   "linux_dmabuf unsupported, falling back to NV12 upload\n");
      direct = false;
    }
  }
  if (!mapped) {
    AVFrame *pixels = f;
    if (hw) {
      downloaded.reset(av_frame_alloc());
      if (!downloaded || av_hwframe_transfer_data(downloaded.get(), f, 0) < 0)
        return false;
      pixels = downloaded.get();
    }
    if (!upload(pixels))
      return false;
  }
  if (!logged) {
    std::fprintf(stderr, "linux_render path=%s\n",
                 mapped ? "dmabuf"
                 : hw   ? "vaapi-upload"
                        : "yuv-upload");
    logged = true;
  }
  glUseProgram(program);
  auto loc = [&](const char *name) {
    return glGetUniformLocation(program, name);
  };
  glUniform1i(loc("luma"), 0);
  glUniform1i(loc("chroma"), 1);
  glUniform1i(loc("redDiff"), 2);
  glUniform1i(loc("planar"), !mapped && format != AV_PIX_FMT_NV12);
  glUniform1i(loc("hd"), f->colorspace == AVCOL_SPC_BT709);
  glUniform1i(loc("fullRange"), f->color_range == AVCOL_RANGE_JPEG);
  auto &r = pic.rows;
  glUniform4f(loc("box"), r[0], r[1], r[2], r[3]);
  glUniform1f(loc("shift"), r[4]);
  glUniform1i(loc("bands"), r[5]);
  glUniform2f(loc("size"), f->width, f->height);
  glBindVertexArray(vao);
  glDrawArrays(GL_TRIANGLES, 0, 3);
  glBindVertexArray(0);
  glUseProgram(0);
  glActiveTexture(GL_TEXTURE0);
  probeDraw(x, y, w, h, f->width, f->height);
  if (mapped) {
    auto &use = uses[slot++ % uses.size()];
    retire(use);
    use.frame.reset(av_frame_clone(f));
    use.fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
    if (!use.fence || !use.frame)
      glFinish();
    else
      glFlush();
  }
  return glGetError() == GL_NO_ERROR;
}
