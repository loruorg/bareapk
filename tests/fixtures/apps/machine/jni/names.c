// Questions for names that an app sends by itself.
#include <android/log.h>
#include <android/multinetwork.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <poll.h>
#include <string.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Machine", __VA_ARGS__)

void ask_names(void) {
    uint8_t answer[512];
    int code = -1, fd = android_res_nquery(NETWORK_UNSPECIFIED, "localhost", 1, 1, 0);
    struct pollfd wait = {.fd = fd, .events = POLLIN};
    int ready = poll(&wait, 1, 5000);
    int len = android_res_nresult(fd, &code, answer, sizeof answer);
    LOG("name ready %d, code %d, %d bytes, %d answers, %u.%u.%u.%u", ready, code, len, answer[7], answer[len - 4],
        answer[len - 3], answer[len - 2], answer[len - 1]);
    fd = android_res_nquery(NETWORK_UNSPECIFIED, "localhost", 1, 1, 0);
    LOG("small room %d, bad name %d", android_res_nresult(fd, &code, answer, 8), android_res_nquery(0, "a..b", 1, 1, 0) < 0);
    struct addrinfo wish = {.ai_family = AF_INET, .ai_socktype = SOCK_STREAM}, *found = NULL;
    int failed = android_getaddrinfofornetwork(NETWORK_UNSPECIFIED, "localhost", "80", &wish, &found);
    char text[32] = "";
    if (!failed) inet_ntop(AF_INET, &((struct sockaddr_in*)found->ai_addr)->sin_addr, text, sizeof text);
    LOG("address %d %s", failed, text);
    if (found != NULL) freeaddrinfo(found);
}
