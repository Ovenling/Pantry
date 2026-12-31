// Diagnostic LD_PRELOAD shim, never linked into Pantry. Only enables its private
// socket inside a pantry-hl-* fixture directory owned by the current user.
// Stats are collected on a worker, not in a signal handler. No malloc hooks.
#define _GNU_SOURCE
#include <malloc.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

static void *serve(void *argument) {
    int listener = (int)(long)argument;
    for (;;) {
        int peer = accept4(listener, NULL, NULL, SOCK_CLOEXEC);
        if (peer < 0) break;
        char command[16] = {0};
        ssize_t count = read(peer, command, sizeof(command)-1);
        int trimmed = -1;
        if (count > 0 && strcmp(command,"trim") == 0) trimmed = malloc_trim(0);
        struct mallinfo2 m = mallinfo2();
        char output[512];
        int length = snprintf(output,sizeof(output),
            "{\"arena\":%zu,\"in_use\":%zu,\"free\":%zu,\"mmap\":%zu,\"trimmed\":%d}\n",
            m.arena,m.uordblks,m.fordblks,m.hblkhd,trimmed);
        if (length > 0) { ssize_t sent = send(peer,output,(size_t)length,MSG_NOSIGNAL); (void)sent; }
        close(peer);
    }
    close(listener);
    return NULL;
}

__attribute__((constructor)) static void initialize(void) {
    const char *root = getenv("XDG_RUNTIME_DIR");
    struct stat st;
    if (!root || strncmp(root,"/tmp/pantry-hl-",15) || stat(root,&st) ||
        !S_ISDIR(st.st_mode) || (st.st_mode & 077) || st.st_uid != geteuid()) return;
    struct sockaddr_un address = {.sun_family=AF_UNIX};
    int length = snprintf(address.sun_path,sizeof(address.sun_path),"%s/heap-%d.sock",root,getpid());
    if (length < 0 || (size_t)length >= sizeof(address.sun_path)) return;
    int listener = socket(AF_UNIX,SOCK_STREAM | SOCK_CLOEXEC,0);
    if (listener < 0) return;
    // The Nix wrapper execs the binary with the same PID; its old socket is inert.
    unlink(address.sun_path);
    if (bind(listener,(struct sockaddr *)&address,sizeof(address)) || listen(listener,1)) {
        close(listener);return;
    }
    pthread_t thread;
    if (pthread_create(&thread,NULL,serve,(void *)(long)listener)) close(listener);
    else pthread_detach(thread);
}
