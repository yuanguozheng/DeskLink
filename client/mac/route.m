// Only prefer a directly attached Ethernet network over Wi-Fi on the same
// private subnet. Never change system service order or select around a VPN.
#import <Foundation/Foundation.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <fcntl.h>
#include <poll.h>
#include <unistd.h>
#include <errno.h>

// 只标记当前桌面流。后台接收高码率视频时，默认服务类型可能出现持续约一秒的小接收窗口。
// 使用系统提供的实时交互音视频类别，不修改系统路由、TCP 缓冲区或其他进程的优先级。
int dl_interactive_video(int fd) {
    const int type = NET_SERVICE_TYPE_RV;
    return setsockopt(fd, SOL_SOCKET, SO_NET_SERVICE_TYPE, &type, sizeof(type));
}

static const uint8_t *addressBytes(const struct sockaddr *a) {
    return a->sa_family == AF_INET6
        ? (const uint8_t *)&((const struct sockaddr_in6 *)a)->sin6_addr
        : (const uint8_t *)&((const struct sockaddr_in *)a)->sin_addr;
}

static unsigned wiredIndex(const struct sockaddr *peer, const struct sockaddr *local) {
    const int family = peer->sa_family;
    const size_t n = family == AF_INET6 ? 16 : 4;
    NSMutableDictionary *types = [NSMutableDictionary dictionary];
    NSArray *devices = CFBridgingRelease(SCNetworkInterfaceCopyAll());
    for (id obj in devices) {
        SCNetworkInterfaceRef net = (__bridge SCNetworkInterfaceRef)obj;
        NSString *name = (__bridge NSString *)SCNetworkInterfaceGetBSDName(net);
        NSString *type = (__bridge NSString *)SCNetworkInterfaceGetInterfaceType(net);
        if (name && type) types[name] = type;
    }
    struct ifaddrs *list = NULL;
    if (getifaddrs(&list)) return 0;
    bool wifi = false;
    unsigned wired = 0;
    for (struct ifaddrs *p = list; p; p = p->ifa_next) {
        if (!p->ifa_addr || !p->ifa_netmask || p->ifa_addr->sa_family != family ||
            (p->ifa_flags & (IFF_UP|IFF_RUNNING)) != (IFF_UP|IFF_RUNNING)) continue;
        const uint8_t *ip = addressBytes(p->ifa_addr);
        const uint8_t *mask = addressBytes(p->ifa_netmask);
        const uint8_t *dst = addressBytes(peer);
        // Reject default or excessively broad masks.
        if (mask[0] != 255 || (n == 16 && mask[5] != 255)) continue;
        size_t i = 0;
        while (i < n && ((ip[i] ^ dst[i]) & mask[i]) == 0) i++;
        if (i != n) continue;
        NSString *type = types[@(p->ifa_name)];
        if ([type isEqual:(__bridge NSString *)kSCNetworkInterfaceTypeIEEE80211] &&
            !memcmp(ip, addressBytes(local), n)) wifi = true;
        if ([type isEqual:(__bridge NSString *)kSCNetworkInterfaceTypeEthernet] &&
            memcmp(ip, dst, n)) wired = if_nametoindex(p->ifa_name);
    }
    freeifaddrs(list);
    return wifi ? wired : 0;
}

int dl_wired_connect(int family, const uint8_t *ip, uint16_t port) {
    @autoreleasepool {
        struct sockaddr_storage dst = {0}, src = {0};
        struct sockaddr *a = (struct sockaddr *)&dst;
        a->sa_family = family;
        if (family == AF_INET6) {
            struct sockaddr_in6 *v = (struct sockaddr_in6 *)a;
            v->sin6_len = sizeof(*v);
            v->sin6_port = htons(port);
            memcpy(&v->sin6_addr, ip, 16);
        } else {
            struct sockaddr_in *v = (struct sockaddr_in *)a;
            v->sin_len = sizeof(*v);
            v->sin_port = htons(port);
            memcpy(&v->sin_addr, ip, 4);
        }
        int probe = socket(family, SOCK_DGRAM, 0);
        if (probe < 0) return -1;
        socklen_t len = sizeof(src);
        bool routed = !connect(probe, a, a->sa_len) &&
            !getsockname(probe, (struct sockaddr *)&src, &len);
        close(probe);
        if (!routed) return -1;
        unsigned index = wiredIndex(a, (struct sockaddr *)&src);
        if (!index) return -1;
        int fd = socket(family, SOCK_STREAM, 0);
        if (fd < 0) return -1;
        int level = family == AF_INET6 ? IPPROTO_IPV6 : IPPROTO_IP;
        int opt = family == AF_INET6 ? IPV6_BOUND_IF : IP_BOUND_IF;
        int flags = fcntl(fd, F_GETFL);
        bool ok = flags >= 0 && !fcntl(fd, F_SETFD, FD_CLOEXEC) &&
            !setsockopt(fd, level, opt, &index, sizeof(index)) &&
            !fcntl(fd, F_SETFL, flags | O_NONBLOCK);
        if (ok && connect(fd, a, a->sa_len)) {
            struct pollfd p = {fd, POLLOUT, 0};
            int error = 0;
            len = sizeof(error);
            ok = errno == EINPROGRESS && poll(&p, 1, 180) > 0 &&
                !getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &len) && !error;
        }
        if (ok && !fcntl(fd, F_SETFL, flags)) return fd;
        close(fd);
        return -1;
    }
}
