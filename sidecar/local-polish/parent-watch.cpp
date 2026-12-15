#include <cerrno>
#include <cstdlib>
#include <pthread.h>
#include <unistd.h>

namespace {
void * wait_for_parent(void *) {
    char byte;
    while (true) {
        const auto count = read(STDIN_FILENO, &byte, 1);
        if (count > 0 || (count < 0 && errno == EINTR)) {
            continue;
        }
        _exit(0);
    }
}

__attribute__((constructor)) void watch_parent() {
    if (std::getenv("VOICETYPR_LOCAL_POLISH_PARENT_PIPE") == nullptr) {
        return;
    }
    pthread_t thread;
    if (pthread_create(&thread, nullptr, wait_for_parent, nullptr) != 0) {
        _exit(1);
    }
    pthread_detach(thread);
}
}
