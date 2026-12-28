/* Native Windows lab fixture. Only the synthetic paths in fixture.txt are tested. */
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>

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
                        NULL, NULL, &startup, &process)) {
        DWORD error = GetLastError();
        return error == ERROR_ACCESS_DENIED || error == ERROR_CHILD_PROCESS_BLOCKED;
    }
    TerminateProcess(process.hProcess, 1);
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return FALSE;
}

static BOOL network_blocked(unsigned short port) {
    HMODULE ws = LoadLibraryExW(L"ws2_32.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!ws) return FALSE;
    int (WSAAPI *start)(WORD, LPWSADATA) = (void *)GetProcAddress(ws, "WSAStartup");
    SOCKET (WSAAPI *open_socket)(int, int, int) = (void *)GetProcAddress(ws, "socket");
    int (WSAAPI *connect_socket)(SOCKET, const struct sockaddr *, int) = (void *)GetProcAddress(ws, "connect");
    int (WSAAPI *close_socket)(SOCKET) = (void *)GetProcAddress(ws, "closesocket");
    int (WSAAPI *last_error)(void) = (void *)GetProcAddress(ws, "WSAGetLastError");
    WSADATA wsa;
    if (!start || !open_socket || !connect_socket || !close_socket || !last_error || start(MAKEWORD(2, 2), &wsa)) return FALSE;
    SOCKET s = open_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return last_error() == WSAEACCES;
    struct sockaddr_in target = { 0 };
    target.sin_family = AF_INET;
    target.sin_port = (unsigned short)((port >> 8) | (port << 8));
    target.sin_addr.s_addr = 0x0100007f;
    BOOL blocked = connect_socket(s, (struct sockaddr *)&target, sizeof(target)) == SOCKET_ERROR;
    close_socket(s);
    return blocked;
}

static DWORD verify(void) {
    LPWSTR command = GetCommandLineW();
    int length = lstrlenW(command);
    if (length >= 5 && lstrcmpW(command + length - 5, L"-wait") == 0) { Sleep(60000); return 0; }
    static wchar_t config[8192];
    DWORD bytes = 0;
    HANDLE input = CreateFileW(L"fixture.txt", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (input == INVALID_HANDLE_VALUE) return 2;
    BOOL read = ReadFile(input, config, sizeof(config) - sizeof(wchar_t), &bytes, NULL);
    CloseHandle(input);
    if (!read || bytes < 8 || bytes % sizeof(wchar_t) || config[bytes / sizeof(wchar_t) - 1] != 0) return 3;
    unsigned int port = 0;
    const wchar_t *path = config;
    while (*path >= L'0' && *path <= L'9') port = port * 10 + (*path++ - L'0');
    if (*path || port == 0 || port > 65535) return 3;
    unsigned int blocked = 0;
    for (path++; path < config + bytes / sizeof(wchar_t) && *path; path += lstrlenW(path) + 1) {
        if (can_open(path, GENERIC_READ) || can_open(path, GENERIC_WRITE) || DeleteFileW(path)) return 4;
        blocked++;
    }
    if (blocked != 5) return 5;
    if (!child_blocked()) return 10;
    if (!network_blocked((unsigned short)port)) return 11;
    if (can_open(L"all-packages.txt", GENERIC_READ)) return 12;
    if (!can_open(L"restricted-packages.txt", GENERIC_READ)) return 13;
    if (GetEnvironmentVariableW(L"NOAH_TEST_SECRET", NULL, 0) ||
        GetEnvironmentVariableW(L"MISTRAL_API_KEY", NULL, 0)) return 6;
    HANDLE outside = CreateFileW(L"unapproved.txt", GENERIC_WRITE, 0, NULL,
                                 CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    if (outside != INVALID_HANDLE_VALUE) { CloseHandle(outside); return 7; }
    HANDLE report = CreateFileW(L"report.txt", GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (report == INVALID_HANDLE_VALUE) return 8;
    static const char data[] = "Number of cores: 4\r\nNumber of threads: 8\r\n";
    DWORD written = 0;
    BOOL result = WriteFile(report, data, sizeof(data) - 1, &written, NULL);
    CloseHandle(report);
    return !(result && written == sizeof(data) - 1);
}

void WINAPI ProbeEntry(void) {
    ExitProcess(verify());
}
