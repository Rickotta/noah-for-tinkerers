/* Windows CLI/GUI fixture. All operations are under the synthetic test cwd. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

static int run(int argc, wchar_t **argv) {
    if (GetEnvironmentVariableW(L"NOAH_TEST_SECRET", NULL, 0) ||
        GetEnvironmentVariableW(L"MISTRAL_API_KEY", NULL, 0)) return 4;
    if (argc == 2 && !wcscmp(argv[1], L"sleep")) { Sleep(60000); return 0; }
    if (argc == 2 && !wcscmp(argv[1], L"evidence")) {
        FILE *report;
        if (fopen_s(&report, "sample.json", "wb")) return 8;
        fputs("{\"temperature\":43,\"device\":\"PRIVATE_SYNTHETIC\"}", report);
        return fclose(report) ? 9 : 0;
    }
    if (argc == 2 && !wcscmp(argv[1], L"delayed")) {
        Sleep(350);
        DWORD written;
        WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), "delayed child", 13, &written, NULL);
        return 0;
    }
    if (argc == 2 && !wcscmp(argv[1], L"spam")) {
        static char payload[4096];
        DWORD written;
        for (int i = 0; i < 80; ++i) {
            if (!WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), payload, sizeof(payload), &written, NULL)) return 16;
        }
        Sleep(100);
        return 0;
    }
    if (argc == 2 && (!wcscmp(argv[1], L"tree") || !wcscmp(argv[1], L"launcher"))) {
        wchar_t image[MAX_PATH];
        BOOL launcher = !wcscmp(argv[1], L"launcher");
        wchar_t detached[] = L"probe.exe delayed";
        wchar_t sleeper[] = L"probe.exe sleep";
        LPWSTR command = launcher ? detached : sleeper;
        STARTUPINFOW startup = { 0 };
        PROCESS_INFORMATION process = { 0 };
        startup.cb = sizeof(startup);
        if (launcher) {
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
            startup.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
            startup.hStdError = GetStdHandle(STD_ERROR_HANDLE);
        }
        if (!GetModuleFileNameW(NULL, image, MAX_PATH) ||
            !CreateProcessW(image, command, NULL, NULL, launcher, CREATE_NO_WINDOW, NULL, NULL, &startup, &process)) return 5;
        if (!launcher) printf("%lu\n%lu\n", GetCurrentProcessId(), process.dwProcessId);
        fflush(stdout);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        if (!launcher) Sleep(60000);
        return 0;
    }
    if (argc != 3 || wcscmp(argv[1], L"arg with space") ||
        wcscmp(argv[2], L"quote\"\\\u0e17\u0e49\u0e32\u0e22")) return 6;
    FILE *report;
    if (fopen_s(&report, "output.txt", "wb")) return 8;
    fputs("private report marker", report);
    if (fclose(report)) return 9;
    DWORD written;
    WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), "stdout marker\n", 14, &written, NULL);
    WriteFile(GetStdHandle(STD_ERROR_HANDLE), "stderr marker\n", 14, &written, NULL);
    return 7;
}

#ifdef GUI_FIXTURE
int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previous, LPWSTR line, int show) {
    (void)previous; (void)line; (void)show;
    HWND window = CreateWindowExW(0, L"STATIC", L"Noah native GUI fixture", WS_OVERLAPPEDWINDOW,
                                 CW_USEDEFAULT, CW_USEDEFAULT, 180, 90, NULL, NULL, instance, NULL);
    if (!window) return 12;
    ShowWindow(window, SW_SHOWNOACTIVATE);
    if (!IsWindowVisible(window)) return 13;
    DestroyWindow(window);
    return run(__argc, __wargv);
}
#else
int wmain(int argc, wchar_t **argv) { return run(argc, argv); }
#endif
