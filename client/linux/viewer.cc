#include <atomic>
#include <chrono>
#include <QGroupBox>
#include <QHBoxLayout>
#include <QSysInfo>
#include <QProcess>
#include <QDragEnterEvent>
#include <QDropEvent>
#include <QUrl>
#include <QFile>
#include <QInputDialog>
#include "video.h"
#include <QActionGroup>
#include <QBuffer>
#include <QCheckBox>
#include <QClipboard>
#include <QCloseEvent>
#include <QDialogButtonBox>
#include <QElapsedTimer>
#include <QFileDialog>
#include <QLabel>
#include <QLineEdit>
#include <QMainWindow>
#include <QMenuBar>
#include <QMessageBox>
#include <QMimeData>
#include <QOpenGLContext>
#include <QOpenGLWidget>
#include <QPushButton>
#include <QScreen>
#include <QStatusBar>
#include <QThread>
#include <QTimer>
#include <QVBoxLayout>
#include <QtWidgets/QApplication>
#include <cstdio>
#include <deque>
#include <mutex>

extern "C" void dl_agent_frame(int x, int y, int width, int height, int rw, int rh);
struct Event {
  const char *name;
  int a = 0, b = 0, c = 0, d = 0;
  QByteArray data{};
};
static std::deque<Event> events;
static void push(Event e) {
  if (!events.empty() && !strcmp(e.name, "mouse") && !e.c &&
      !strcmp(events.back().name, "mouse") && !events.back().c)
    events.pop_back();
  events.push_back(std::move(e));
}
static void textEvent(const char *name, QByteArray data) {
  push({name, 0, 0, 0, 0, std::move(data)});
}

class Screen final : public QOpenGLWidget {
  QSize remoteSize;
  QRect remoteRect;
  Renderer renderer;
  std::mutex mutex;
  std::deque<std::unique_ptr<Picture>> pending;
  std::unique_ptr<Picture> shown;
  bool wakeQueued = false, swapPending = false, paintedPending = false;
  bool ready = false, dirty = false;
  int wheelX = 0, wheelY = 0;
  QElapsedTimer timer;
  uint64_t count = 0, last = 0;
  int64_t paintedReceived = 0;
  bool takePending(bool newest = false) {
    std::lock_guard<std::mutex> lock(mutex);
    using namespace std::chrono;
    const auto now = duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
    // 仅保留很短的抖动余量；后台恢复时直接取新图像，避免播放积压画面。
    while (pending.size() > 1 && (newest || now - pending.front()->received > 25000))
      pending.pop_front();
    if (pending.empty()) return false;
    shown = std::move(pending.front());
    pending.pop_front();
    dirty = swapPending = true;
    return true;
  }
  QRect area() const {
    if (!shown)
      return {};
    QSize s(shown->frame->width, shown->frame->height);
    s.scale(size(), Qt::KeepAspectRatio);
    return QRect((width() - s.width()) / 2, (height() - s.height()) / 2,
                 s.width(), s.height());
  }
  void clean() {
    if (!context())
      return;
    makeCurrent();
    renderer.release();
    doneCurrent();
    ready = false;
  }
  void initializeGL() override {
    connect(context(), &QOpenGLContext::aboutToBeDestroyed, this,
            &Screen::clean, Qt::DirectConnection);
    ready = renderer.init();
    preferSlices.store(ready && Renderer::preferSlices());
    if (!ready)
      push({"gl_error"});
  }
  void paintGL() override {
    if (!ready || !shown)
      return;
    using namespace std::chrono;
    const auto now = duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
    if (swapPending && now - shown->received > 32000)
      takePending(true);
    auto r = area();
    const auto scale = devicePixelRatioF();
    if (!renderer.draw(*shown, qRound(r.x() * scale),
                       qRound((height() - r.y() - r.height()) * scale),
                       qRound(r.width() * scale), qRound(r.height() * scale))) {
      ready = false;
      push({"gl_error"});
      return;
    }
    if (!dirty)
      return;
    dirty = false;
    paintedPending = true;
    paintedReceived = shown->received;
    auto frame = shown->frame.get();
    const int x = qRound(r.x() * scale);
    const int y = qRound((height() - r.y() - r.height()) * scale);
    const QSize dims(frame->width,frame->height);
    if (dims!=remoteSize || r!=remoteRect) {
      remoteSize=dims;
      remoteRect=r;
      setAccessibleDescription(QString("Remote desktop %1×%2. Video area in view points: x=%3 y=%4 width=%5 height=%6")
          .arg(dims.width()).arg(dims.height()).arg(r.x()).arg(r.y()).arg(r.width()).arg(r.height()));
    }
    dl_agent_frame(x,y,qRound(r.width()*scale),qRound(r.height()*scale),frame->width,frame->height);
    count++;
    if (probe) {
      using namespace std::chrono;
      auto submitted = duration_cast<microseconds>(steady_clock::now().time_since_epoch()).count();
      auto wall = duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count();
      std::fprintf(stderr,"linux_path n=%lu wall=%lld submitted=%lld received=%lld bytes=%d hevc=%d w=%d h=%d\n",
          count, (long long)wall, (long long)submitted, (long long)shown->received,
          shown->bytes, shown->hevc, frame->width, frame->height);
    }
    if (count == 1 || timer.elapsed() >= 1000) {
      auto f = shown->frame.get();
      auto fps = 1000. * (count - last) / std::max<qint64>(1, timer.elapsed());
      QString info = QString("%1×%2 · %3 · %4 fps")
                         .arg(f->width)
                         .arg(f->height)
                         .arg(f->format == AV_PIX_FMT_VAAPI ? "VA-API" : "CPU")
                         .arg(fps, 0, 'f', 1);
      textEvent("stats", info.toUtf8());
      if (last)
        std::fprintf(stderr, "linux_view submitted=%lu fps=%.2f\n", count, fps);
      timer.restart();
      last = count;
    }
    if (probe && count == probe) {
      std::fprintf(stderr, "ui submitted=%lu\n", count);
      push({"quit"});
    }
  }
  bool leftHeld = false, offered = false, exporting = false;
  void resetDrag() {
    if (exporting) setCursor(Qt::BlankCursor);
    leftHeld = offered = exporting = false;
  }
  void exportAt(QPoint pt) {
    if (!leftHeld || !offered || exporting || rect().contains(pt)) return;
    exporting = true;
    setCursor(Qt::DragCopyCursor);
    push({"key", 9, 1});
    push({"key", 9, 0});
    push({"release"});
  }
  void dragEnterEvent(QDragEnterEvent *e) override {
    const auto urls = e->mimeData()->urls();
    if (urls.isEmpty() || urls.size() > 256 || !(e->possibleActions() & Qt::CopyAction)) return;
    for (const auto &u : urls)
      if (!u.isLocalFile() || !u.host().isEmpty()) return;
    e->setDropAction(Qt::CopyAction);
    e->accept();
  }
  void dragMoveEvent(QDragMoveEvent *e) override {
    if (!area().contains(e->position().toPoint())) {e->ignore(); return;}
    e->setDropAction(Qt::CopyAction);
    e->accept();
  }
  void dropEvent(QDropEvent *e) override {
    const QRect r = area();
    const QPoint pt = e->position().toPoint() - r.topLeft();
    if (r.width()<2 || r.height()<2 || !r.contains(e->position().toPoint())) return;
    QByteArray paths;
    const auto urls = e->mimeData()->urls();
    if (urls.isEmpty() || urls.size()>256 || !(e->possibleActions() & Qt::CopyAction)) return;
    for (const auto &u : urls) {
      if (!u.isLocalFile() || !u.host().isEmpty()) return;
      const auto path = QFile::encodeName(u.toLocalFile());
      if (!path.startsWith('/') || path.contains(char(0))) return;
      if (!paths.isEmpty()) paths.append(char(0));
      paths.append(path);
    }
    push({"drop",int(pt.x()*65535LL/(r.width()-1)),int(pt.y()*65535LL/(r.height()-1)),0,0,paths});
    e->setDropAction(Qt::CopyAction);
    e->accept();
  }
  void key(QKeyEvent *e, bool down) {
    if (exporting && e->key()==Qt::Key_Escape) {resetDrag();return;}
    if (e->isAutoRepeat())
      return;
    auto k = e->nativeScanCode();
    if (k >= 8 && k <= 255)
      push({"key", int(k), down});
  }
  bool event(QEvent *e) override {
    // QWidget normally consumes Tab for focus traversal.
    if (e->type() == QEvent::KeyPress || e->type() == QEvent::KeyRelease) {
      key(static_cast<QKeyEvent *>(e), e->type() == QEvent::KeyPress);
      return true;
    }
    return QOpenGLWidget::event(e);
  }
  void focusOutEvent(QFocusEvent *e) override {
    resetDrag();
    push({"release"});
    wheelX = wheelY = 0;
    QOpenGLWidget::focusOutEvent(e);
  }
  void showEvent(QShowEvent *e) override {
    QOpenGLWidget::showEvent(e);
    if (shown) {
      update();
      push({"refresh"});
    }
  }
  void pointer(QPoint pt, int button, bool down) {
    auto r = area();
    if (r.width() < 2 || r.height() < 2 || (down && !r.contains(pt)))
      return;
    auto norm = [](int p, int n) {
      return int(std::clamp(p, 0, n - 1) * 65535LL / (n - 1));
    };
    push({"mouse", norm(pt.x() - r.left(), r.width()),
          norm(pt.y() - r.top(), r.height()), button, down});
  }
  void button(QMouseEvent *e, bool down) {
    const int k = e->button() == Qt::LeftButton     ? 1
                  : e->button() == Qt::MiddleButton ? 2
                  : e->button() == Qt::RightButton  ? 3
                                                    : 0;
    if (k==1) {
      if (down) {
        resetDrag();
        leftHeld=area().contains(e->position().toPoint());
      } else {
        exportAt(e->position().toPoint());
        const bool send = exporting;
        resetDrag();
        if (send) {
          const auto pt=e->globalPosition().toPoint();
          auto *s=QGuiApplication::screenAt(pt);
          if (s && QGuiApplication::platformName()=="xcb") {
            const QPoint native=s->geometry().topLeft()+(pt-s->geometry().topLeft())*s->devicePixelRatio();
            push({"fetch",native.x(),native.y()});
          } else push({"unsupported_drop"});
          return;
        }
      }
    }
    if (k)
      pointer(e->position().toPoint(), k, down);
  }
  void mousePressEvent(QMouseEvent *e) override { button(e, true); }
  void mouseReleaseEvent(QMouseEvent *e) override { button(e, false); }
  void mouseMoveEvent(QMouseEvent *e) override {
    exportAt(e->position().toPoint());
    if (exporting) return;
    pointer(e->position().toPoint(), 0, false);
  }
  void wheelEvent(QWheelEvent *e) override {
    auto delta = e->angleDelta();
    if (delta.isNull())
      delta = e->pixelDelta() * 3;
    auto axis = [&](int &v, int d, int pos, int neg) {
      v = std::clamp(v + d, -1200, 1200);
      while (v >= 120 || v <= -120) {
        pointer(e->position().toPoint(), v > 0 ? pos : neg, true);
        v += v > 0 ? -120 : 120;
      }
    };
    axis(wheelY, delta.y(), 4, 5);
    axis(wheelX, delta.x(), 7, 6);
  }

public:
  std::atomic<bool> preferSlices{false};
  bool acceptOffer(bool enable) {
    if (!enable) { resetDrag(); return false; }
    if (!leftHeld || !(QApplication::mouseButtons() & Qt::LeftButton)) return false;
    offered=true;
    exportAt(mapFromGlobal(QCursor::pos()));
    return true;
  }
  unsigned probe = qEnvironmentVariableIntValue("DESKLINK_UI_PROBE");
  explicit Screen(QWidget *p) : QOpenGLWidget(p) {
    connect(this, &QOpenGLWidget::frameSwapped, this, [this] {
      renderer.swapped(paintedReceived);
    });
    connect(this, &QOpenGLWidget::frameSwapped, this, [this] {
      if (!paintedPending) return;
      paintedPending = swapPending = false;
      if (takePending()) update();
    });
    setObjectName("desklink_remote_desktop");
    setAccessibleName("Remote desktop");
    setAcceptDrops(true);
    setMouseTracking(true);
    setFocusPolicy(Qt::StrongFocus);
    setCursor(Qt::BlankCursor);
    timer.start();
  }
  ~Screen() override {
    if (context())
      disconnect(context(), nullptr, this, nullptr);
    clean();
  }
  // 等待交换完成后再消费下一张图像，避免一次突发到帧被合并成最后一张。
  // 至多两张待显示图像；不补帧，隐藏时不保留历史画面。
  void submit(std::unique_ptr<Picture> pic) {
    bool notify;
    {
      std::lock_guard<std::mutex> lock(mutex);
      if (!pending.empty()) {
        auto a = pending.back()->frame.get(), b = pic->frame.get();
        if (a->width != b->width || a->height != b->height || a->format != b->format ||
            pending.back()->hevc != pic->hevc) pending.clear();
      }
      pending.push_back(std::move(pic));
      while (pending.size() > 2) pending.pop_front();
      notify = !wakeQueued;
      wakeQueued = true;
    }
    if (notify)
      QMetaObject::invokeMethod(
          this,
          [this] {
            {
              std::lock_guard<std::mutex> lock(mutex);
              wakeQueued = false;
            }
            const bool hidden = !isVisible() || window()->isMinimized();
            if ((!swapPending || hidden) && takePending(hidden)) update();
          },
          Qt::QueuedConnection);
  }
};

class Window final : public QMainWindow {
  bool writing = false, automatic = false;
  QString rotation;
  QTimer debounce;
  void closeEvent(QCloseEvent *e) override {
    push({"quit"});
    e->accept();
  }
  void resizeEvent(QResizeEvent *e) override {
    QMainWindow::resizeEvent(e);
    debounce.start(350);
  }
  void follow() {
    if (!automatic)
      return;
    auto d = screenView->height() > screenView->width() * 1.08   ? "portrait"
             : screenView->width() > screenView->height() * 1.08 ? "landscape"
                                                                 : "";
    if (*d && rotation != d) {
      rotation = d;
      textEvent("rotate", rotation.toUtf8());
    }
  }

public:
  Screen *screenView;
  bool sync;
  QTimer poll;
  Window(QString direction, bool enable) : sync(enable) {
    screenView = new Screen(this);
    setCentralWidget(screenView);
    setWindowTitle("DeskLink · 正在连接");
    automatic = direction == "auto";
    rotation = automatic ? "landscape" : direction;
    auto video = menuBar()->addMenu("画面");
    auto add = [this](QMenu *m, QString label, const char *cmd, int n = 0) {
      auto a = m->addAction(label);
      connect(a, &QAction::triggered, this, [cmd, n] { push({cmd, n}); });
    };
    auto full = video->addAction("切换全屏");
    connect(full, &QAction::triggered, this,
            [this] { isFullScreen() ? showNormal() : showFullScreen(); });
    add(video, "刷新画面", "refresh");
    auto rotate = video->addMenu("方向");
    auto group = new QActionGroup(this);
    for (auto [title, value] : {std::pair{"跟随窗口", "auto"},
                                {"横屏", "landscape"},
                                {"竖屏", "portrait"},
                                {"保持原样", "keep"}}) {
      auto a = rotate->addAction(title);
      group->addAction(a);
      a->setCheckable(true);
      a->setChecked(direction == value);
      connect(a, &QAction::triggered, this, [this, value] {
        automatic = !strcmp(value, "auto");
        if (automatic)
          follow();
        else {
          rotation = value;
          textEvent("rotate", rotation.toUtf8());
        }
      });
    }
    debounce.setSingleShot(true);
    connect(&debounce, &QTimer::timeout, this, &Window::follow);
    auto share = menuBar()->addMenu("传输");
    auto clip = share->addAction("自动同步剪贴板");
    clip->setCheckable(true);
    clip->setChecked(sync);
    connect(clip, &QAction::toggled, this, [this](bool on) {
      sync = on;
      push({"sync", on});
    });
    auto sound = share->addAction("播放远端声音");
    sound->setCheckable(true);
    connect(sound, &QAction::toggled, this,
            [](bool on) { push({"audio", on}); });
    auto upload = share->addAction("发送文件…");
    connect(upload, &QAction::triggered, this, [this] {
      auto picker = new QFileDialog(this, "发送文件");
      picker->setAttribute(Qt::WA_DeleteOnClose);
      picker->setFileMode(QFileDialog::ExistingFiles);
      connect(picker, &QFileDialog::filesSelected, this,
              [](const QStringList &paths) {
                if (!paths.isEmpty())
                  textEvent("upload", paths.join(QChar(0)).toUtf8());
              });
      picker->open();
    });
    add(share, "从远端取回文件…", "download");
    add(share, "取消传输", "cancel");
    add(menuBar()->addMenu("连接"), "断开", "quit");
    connect(QApplication::clipboard(), &QClipboard::dataChanged, this, [this] {
      if (!sync || writing || QApplication::clipboard()->ownsClipboard())
        return;
      auto m = QApplication::clipboard()->mimeData();
      if (!m || m->hasUrls() ||
          m->hasFormat("application/x-kde-passwordManagerHint") ||
          m->hasFormat("application/x-x870-clipboard"))
        return;
      if (m->hasImage()) {
        auto img = QApplication::clipboard()->image();
        if (img.isNull() || qint64(img.width()) * img.height() > 32000000)
          return;
        QByteArray png;
        QBuffer buffer(&png);
        buffer.open(QIODevice::WriteOnly);
        if (img.save(&buffer, "PNG") && png.size() <= 24 * 1024 * 1024)
          textEvent("clip", "P" + png);
      } else if (m->hasText()) {
        auto s = m->text().toUtf8();
        if (!s.isEmpty() && s.size() <= 4194304)
          textEvent("clip", "T" + s);
      }
    });
    auto size = direction == "portrait" ? QSize(720, 1280) : QSize(1280, 720);
    auto avail = screen()->availableGeometry().size() * .9;
    if (size.width() > avail.width() || size.height() > avail.height())
      size.scale(avail, Qt::KeepAspectRatio);
    resize(size);
    setMinimumSize(300, 200);
    show();
    screenView->setFocus();
    poll.start(16);
    QTimer::singleShot(2000, this, [this] {
      if (!screenView->isValid())
        push({"gl_error"});
    });
  }
  void paste(const uint8_t *data, size_t len) {
    writing = true;
    auto p = reinterpret_cast<const char *>(data + 1);
    auto mime = std::make_unique<QMimeData>();
    if (data[0] == 'T')
      mime->setText(QString::fromUtf8(p, len - 1));
    else {
      auto image = QImage::fromData(data + 1, len - 1, "PNG");
      if (!image.isNull())
        mime->setImageData(image);
    }
    if (mime->hasText() || mime->hasImage()) {
      mime->setData("application/x-x870-clipboard", "1");
      QApplication::clipboard()->setMimeData(mime.release());
    }
    writing = false;
  }
};

// Only dl_decode runs on a worker. Rust joins it before dl_close destroys the
// UI.
static QApplication *app;
static Window *win;
static int argc = 1;
static char title[] = "DeskLink";
static char *argv[] = {title, nullptr};
extern "C" void dl_devices();
extern "C" bool dl_prepare_share();
extern "C" bool dl_password(const char *message, unsigned char *output) {
  bool ok = false;
  auto data = QInputDialog::getText(QApplication::activeWindow(), "DeskLink", QString::fromUtf8(message),
      QLineEdit::Password, {}, &ok).toUtf8();
  if (!ok) return false;
  if (data.size() > 256) {
    QMessageBox::warning(QApplication::activeWindow(), "DeskLink", "密码最多 256 字节");
    return false;
  }
  std::copy(data.begin(), data.end(), output);
  data.fill(0);
  return true;
}
extern "C" int dl_choose_device(const char *title, const char *items) {
  auto entries = QString::fromUtf8(items).split('\n');
  bool ok = false;
  auto selected = QInputDialog::getItem(QApplication::activeWindow(), "DeskLink",
      QString::fromUtf8(title), entries, 0, false, &ok);
  return ok ? entries.indexOf(selected) : -1;
}

extern "C" const char *dl_init(const char *value, bool ask, int *options) {
  if (qEnvironmentVariableIsEmpty("QT_XCB_GL_INTEGRATION"))
    qputenv("QT_XCB_GL_INTEGRATION", "xcb_egl");
  QSurfaceFormat f;
  f.setVersion(3, 3);
  f.setProfile(QSurfaceFormat::CoreProfile);
  f.setSwapInterval(1);
  f.setRenderableType(QSurfaceFormat::OpenGL);
  QSurfaceFormat::setDefaultFormat(f);
  app = new QApplication(argc, argv);
  app->setDesktopFileName("desklink");
  app->setQuitOnLastWindowClosed(false);
  static QByteArray address;
  address = value;
  if (ask) {
    QDialog dialog;
    dialog.setWindowTitle("DeskLink");
    dialog.setWindowFlag(Qt::WindowMinimizeButtonHint);
    dialog.setMinimumWidth(710);
    dialog.setStyleSheet(R"(
        QGroupBox { font-size: 17px; font-weight: bold; border: 1px solid palette(mid);
                    border-radius: 10px; margin-top: 12px; padding-top: 10px; }
        QGroupBox::title { subcontrol-origin: margin; left: 14px; padding: 0 5px; }
        QLineEdit { padding: 7px; border: 1px solid palette(mid); border-radius: 5px; }
        QLineEdit:focus { border: 1px solid palette(highlight); }
        QPushButton { min-height: 29px; min-width: 92px; }
        QPushButton:default:enabled { background-color: palette(highlight);
            color: palette(highlighted-text); border-radius: 5px; }
        QPushButton:default:pressed { background-color: palette(dark); }
    )");
    QHBoxLayout columns(&dialog);
    columns.setContentsMargins(22,22,22,22);
    columns.setSpacing(16);
    QGroupBox local("本机共享"), remote("连接远程桌面");
    columns.addWidget(&local, 4);
    columns.addWidget(&remote, 5);
    QVBoxLayout panel(&local), layout(&remote);
    for(auto column : {&panel,&layout}){
      column->setContentsMargins(18,24,18,18);
      column->setSpacing(12);
    }
    QLabel name("本机名称"), heading("IP 或主机名");
    panel.addWidget(&name);
    QLineEdit machine(QSysInfo::machineHostName());
    machine.setReadOnly(true);
    panel.addWidget(&machine);
    QLabel status("未共享 · TCP 49215");
    status.setTextFormat(Qt::PlainText);
    status.setWordWrap(true);
    panel.addWidget(&status);
    panel.addStretch();
    QHBoxLayout controls;
    QPushButton share("开启共享"), devices("管理访问");
    controls.addWidget(&share);
    controls.addWidget(&devices);
    panel.addLayout(&controls);
    layout.addWidget(&heading);
    QLineEdit host(QString::fromUtf8(value));
    host.setPlaceholderText("IP 或主机名，默认端口 49215");
    host.setClearButtonEnabled(true);
    layout.addWidget(&host);
    QCheckBox sync("自动同步剪贴板");
    sync.setChecked(options[0]);
    layout.addWidget(&sync);
    QLabel tip("优先使用 SSH 密钥，失败时自动直连。");
    tip.setWordWrap(true);
    layout.addWidget(&tip);
    layout.addStretch();
    QPushButton ok("连接");
    ok.setDefault(true);
    layout.addWidget(&ok,0,Qt::AlignRight);
    ok.setEnabled(!host.text().trimmed().isEmpty());
    QObject::connect(&host,&QLineEdit::textChanged,&ok,
       [&](const QString &s){ ok.setEnabled(!s.trimmed().isEmpty()); });
    QProcess server;
    QTimer timeout;
    timeout.setSingleShot(true);
    server.setProcessChannelMode(QProcess::ForwardedErrorChannel);
    QObject::connect(&devices,&QPushButton::clicked,&dialog,[]{dl_devices();});
    auto reset=[&]{
      timeout.stop();
      share.setText("开启共享");
      share.setEnabled(true);
      status.setText("未共享 · TCP 49215");
    };
    QObject::connect(&server,&QProcess::finished,&dialog,[&]{
      bool failed=timeout.isActive();
      reset();
      if(failed)status.setText("启动失败，请检查密钥环和端口 49215。");
    });
    QObject::connect(&server,&QProcess::errorOccurred,&dialog,[&](QProcess::ProcessError e){
      if(e==QProcess::FailedToStart){reset();status.setText(server.errorString());}
    });
    QObject::connect(&server,&QProcess::readyReadStandardOutput,&dialog,[&]{
      if(server.canReadLine() && server.readLine()=="READY\n"){
        timeout.stop();
        status.setText("正在共享 · TCP 49215\n可最小化窗口，关闭窗口将停止共享。");
        share.setText("停止共享");
        share.setEnabled(true);
      }
    });
    QObject::connect(&timeout,&QTimer::timeout,&dialog,[&]{server.kill();});
    QObject::connect(&share,&QPushButton::clicked,&dialog,[&]{
      if(server.state()!=QProcess::NotRunning){server.kill();return;}
      if(!dl_prepare_share())return;
      share.setEnabled(false);
      status.setText("正在启动共享服务");
      timeout.start(8000);
      server.start(QCoreApplication::applicationFilePath(),{"--pair-ui"});
    });
    QObject::connect(&ok,&QPushButton::clicked,&dialog,[&]{
      if(server.state()==QProcess::NotRunning){dialog.accept();return;}
      QProcess viewer;
      auto env=QProcessEnvironment::systemEnvironment();
      env.insert("DESKLINK_CLIPBOARD",sync.isChecked()?"1":"0");
      viewer.setProcessEnvironment(env);
      viewer.setProgram(QCoreApplication::applicationFilePath());
      viewer.setArguments({"--host",host.text().trimmed()});
      tip.setText(viewer.startDetached()?"已打开连接窗口":"连接窗口启动失败");
    });
    host.setFocus();
    host.selectAll();
    int result=dialog.exec();
    if(server.state()!=QProcess::NotRunning){server.kill();server.waitForFinished(2000);}
    if(result!=QDialog::Accepted)return nullptr;
    address = host.text().trimmed().toUtf8();
    options[0] = sync.isChecked();
  }
  return address.constData();
}
extern "C" void dl_open(const char *mode, bool sync) {
  win = new Window(QString::fromUtf8(mode), sync);
}
extern "C" void dl_close() {
  delete win;
  delete app;
}
extern "C" void dl_error(const char *msg) {
  QMessageBox err(QMessageBox::Warning, "DeskLink", QString::fromUtf8(msg),
                  QMessageBox::Ok, win);
  err.setTextFormat(Qt::PlainText);
  err.exec();
}
extern "C" bool dl_busy(const char *peer) {
  QMessageBox q(QMessageBox::Question, "DeskLink",
                QString("桌面正在由 %1 使用。断开旧连接并接管？")
                    .arg(QString::fromUtf8(peer)),
                QMessageBox::Yes | QMessageBox::No, win);
  q.setTextFormat(Qt::PlainText);
  q.setDefaultButton(QMessageBox::No);
  QTimer::singleShot(55000, &q, &QDialog::reject);
  return q.exec() == QMessageBox::Yes;
}
extern "C" bool dl_offer(bool enable) {return win->screenView->acceptOffer(enable);}
static QString sessionLabel;
extern "C" void dl_label(const char *s) {
  sessionLabel = QString::fromUtf8(s);
  win->screenView->setAccessibleName("Remote desktop · " + sessionLabel);
}
extern "C" void dl_title(const char *s) {
  win->setWindowTitle("DeskLink · " + sessionLabel + " · " + QString::fromUtf8(s));
}
extern "C" void dl_paste(const uint8_t *b, size_t n) { win->paste(b, n); }
extern "C" const char *dl_next(int *args, const uint8_t **buf, size_t *len) {
  if (events.empty())
    QCoreApplication::processEvents(QEventLoop::WaitForMoreEvents);
  QCoreApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
  if (events.empty())
    return nullptr;
  static Event e;
  e = std::move(events.front());
  events.pop_front();
  args[0] = e.a;
  args[1] = e.b;
  args[2] = e.c;
  args[3] = e.d;
  *buf = reinterpret_cast<const uint8_t *>(e.data.constData());
  *len = e.data.size();
  return e.name;
}
extern "C" bool dl_decode(Decoder *decoder, const uint8_t *data, int len, int w,
                          int h, bool hevc, bool key, bool reset,
                          const int *rows) {
  auto pic = std::make_unique<Picture>();
  pic->bytes = len;
  pic->hevc = hevc;
  pic->received = std::chrono::duration_cast<std::chrono::microseconds>(
      std::chrono::steady_clock::now().time_since_epoch()).count();
  pic->frame = decoder->decode(data, len, w, h, hevc, key, reset,
                               win->screenView->preferSlices.load());
  if (!pic->frame)
    return false;
  std::copy_n(rows, 6, pic->rows.begin());
  win->screenView->submit(std::move(pic));
  return true;
}
extern "C" Decoder *dl_decoder() { return new Decoder; }
extern "C" void dl_free(Decoder *decoder) { delete decoder; }
