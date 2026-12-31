#include <ApplicationServices/ApplicationServices.h>
#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv)
{
    if (argc != 3 || (strcmp(argv[2], "forward") && strcmp(argv[2], "backward"))) {
        fprintf(stderr, "usage: %s SCRATCH_APP_PID forward|backward\n", argv[0]);
        return 2;
    }

    char *end;
    errno = 0;
    long pid = strtol(argv[1], &end, 10);
    if (errno || *end || pid <= 0 || pid > INT_MAX)
        return 2;

    CGKeyCode code = !strcmp(argv[2], "forward") ? 37 : 38; /* ANSI L or J */
    CGEventRef down = CGEventCreateKeyboardEvent(NULL, code, true);
    CGEventRef up = CGEventCreateKeyboardEvent(NULL, code, false);
    if (!down || !up)
        return 1;
    CGEventPostToPid((pid_t)pid, down);
    CGEventPostToPid((pid_t)pid, up);
    CFRelease(down);
    CFRelease(up);
    return 0;
}
