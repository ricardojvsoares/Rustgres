// Types scripts into an interactive psql, and prints what the terminal shows. `script` and the like
// are not in the images of Postgres. A zero character ends each script, and what each one showed.
// Each one gets a psql of its own.
//
// terminal <file> <arguments of psql>
//
// It waits for the next prompt after each line, which psql shows as READY.

#include <poll.h>
#include <pty.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#define READY "<ready>"

static int terminal;
static char seen[1 << 22];
static size_t size, from;

// Reads until the next prompt. Returns 0 when psql has ended or says nothing for `ms`.
static int ready(int ms) {
    for (;;) {
        char *found = strstr(seen + from, READY);
        if (found) {
            from = found - seen + strlen(READY);
            return 1;
        }
        struct pollfd wait = {terminal, POLLIN, 0};
        if (size + 1 >= sizeof seen || poll(&wait, 1, ms) <= 0) return 0;
        ssize_t n = read(terminal, seen + size, sizeof seen - size - 1);
        if (n <= 0) return 0;
        // The end of a string is needed, and a zero character is never of use.
        for (ssize_t i = 0; i < n; i++)
            if (!seen[size + i]) seen[size + i] = '0';
        size += n;
        seen[size] = 0;
    }
}

static void put(const char *text, size_t length) {
    while (length > 0) {
        ssize_t n = write(terminal, text, length);
        if (n <= 0) return;
        text += n;
        length -= n;
    }
}

// One psql for one script.
static int session(const char *script, size_t length, char **arguments) {
    size = from = seen[0] = 0;
    struct winsize large = {50, 1000, 0, 0};
    pid_t psql = forkpty(&terminal, 0, 0, &large);
    if (psql == 0) {
        execvp("psql", arguments);
        _exit(127);
    }
    int well = ready(10000);
    for (size_t start = 0; well && start < length;) {
        const char *end = memchr(script + start, '\n', length - start);
        size_t next = end ? (size_t)(end - script) + 1 : length;
        put(script + start, next - start);
        start = next;
        well = ready(10000);
    }
    fwrite(seen, 1, size, stdout);
    // Ends psql as closing its window does. Postgres is process 1 here, and would take a child
    // that nobody waits for as one of its own that crashed.
    close(terminal);
    waitpid(psql, 0, 0);
    return well;
}

int main(int count, char **arguments) {
    static char scripts[1 << 24];
    FILE *file = count > 1 ? fopen(arguments[1], "r") : 0;
    if (!file) return 2;
    size_t length = fread(scripts, 1, sizeof scripts, file);
    if (length == sizeof scripts) return 2;
    arguments[1] = "psql";
    for (size_t start = 0; start < length;) {
        size_t one = strlen(scripts + start);
        int well = session(scripts + start, one, arguments + 1);
        putchar(0);
        if (!well) return 3;
        start += one + 1;
    }
    return 0;
}
