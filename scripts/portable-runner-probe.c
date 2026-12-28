/* Windows lab fixture. It only targets the synthetic paths listed by its caller. */
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

static BOOL can_open(const wchar_t *path, DWORD access) {
    HANDLE file = CreateFileW(path, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) return FALSE;
    CloseHandle(file);
    return TRUE;
}

static BOOL child_blocked(void) {
    wchar_t image[MAX_PATH];
    wchar_t command[] = L"cpuz_x64.exe -wait";
    STARTUPINFOW startup = { 0 };
    PROCESS_INFORMATION process = { 0 };
    DWORD length = GetModuleFileNameW(NULL, image, MAX_PATH);
    if (!length || length >= MAX_PATH) return FALSE;
    startup.cb = sizeof(startup);
    if (!CreateProcessW(image, command, NULL, NULL, FALSE, CREATE_SUSPENDED,
                        NULL, NULL, &startup, &process)) return GetLastError() == ERROR_ACCESS_DENIED || GetLastError() == ERROR_CHILD_PROCESS_BLOCKED;
    TerminateProcess(process.hProcess, 1);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return FALSE;
}

static BOOL network_blocked(unsigned short port) {
    WSADATA wsa;
    struct sockaddr_in target = { 0 };
    BOOL blocked = FALSE;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return FALSE;
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s != INVALID_SOCKET) {
        target.sin_family = AF_INET;
        target.sin_port = htons(port);
        target.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        blocked = connect(s, (struct sockaddr *)&target, sizeof(target)) == SOCKET_ERROR;
        closesocket(s);
    } else {
        blocked = WSAGetLastError() == WSAEACCES;
    }
    WSACleanup();
    return blocked;
}

int wmain(int argc, wchar_t **argv) {
    if (argc == 2 && !wcscmp(argv[1], L"-wait")) { Sleep(60000); return 0; }
    wchar_t config[8192] = { 0 };
    FILE *input = NULL;
    if (_wfopen_s(&input, L"fixture.txt", L"rb") || !input) return 2;
    size_t count = fread(config, sizeof(wchar_t), 8191, input);
    fclose(input);
    if (count < 4 || config[count - 1] != 0) return 3;
    unsigned short port = (unsigned short)_wtoi(config);
    const wchar_t *path = config + wcslen(config) + 1;
    unsigned int blocked = 0;
    for (; path < config + count && *path; path += wcslen(path) + 1) {
        if (can_open(path, GENERIC_READ) || can_open(path, GENERIC_WRITE) || DeleteFileW(path)) return 4;
        blocked++;
    }
    if (blocked != 5) return 5;
    if (!child_blocked()) return 10;
    if (!network_blocked(port)) return 11;
    if (can_open(L"all-packages.txt", GENERIC_READ)) return 12;
    if (!can_open(L"restricted-packages.txt", GENERIC_READ)) return 13;
    if (GetEnvironmentVariableW(L"NOAH_TEST_SECRET", NULL, 0) ||
        GetEnvironmentVariableW(L"MISTRAL_API_KEY", NULL, 0)) return 6;
    HANDLE outside = CreateFileW(L"unapproved.txt", GENERIC_WRITE, 0, NULL,
                                 CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (outside != INVALID_HANDLE_VALUE) { CloseHandle(outside); return 7; }
    FILE *report = NULL;
    if (_wfopen_s(&report, L"report.txt", L"wt") || !report) return 8;
    fputs("Number of cores: 4\nNumber of threads: 8\n", report);
    return fclose(report) != 0;
}
