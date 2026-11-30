#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef HRESULT (WINAPI *PFN_D3DCompile)(LPCVOID pSrcData, SIZE_T SrcDataSize,
    LPCSTR pSourceName, const void *pDefines, void *pInclude,
    LPCSTR pEntrypoint, LPCSTR pTarget, UINT Flags1, UINT Flags2,
    void **ppCode, void **ppErrorMsgs);

typedef struct { void *lpVtbl; } IBlob;

/* --- minimal ID3DInclude implementation --- */
typedef struct IncludeImpl { void *lpVtbl; char base[512]; } IncludeImpl;
static char g_buf[1 << 16];

static HRESULT STDMETHODCALLTYPE inc_QueryInterface(void *self, const GUID *riid, void **ppv) { *ppv = self; return 0; }
static ULONG STDMETHODCALLTYPE inc_AddRef(void *self) { return 1; }
static ULONG STDMETHODCALLTYPE inc_Release(void *self) { return 1; }

static HRESULT STDMETHODCALLTYPE inc_Open(void *self, int type, LPCSTR file, LPCVOID parent, LPCVOID *ppData, UINT *pBytes) {
    IncludeImpl *me = (IncludeImpl *)self;
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s", me->base, file);
    HANDLE f = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) {
        fprintf(stderr, "include open failed: %s\n", path);
        return 0x80070002;
    }
    DWORD size = GetFileSize(f, NULL), rd = 0;
    if (size > sizeof(g_buf)) { CloseHandle(f); return 0x8007007A; }
    ReadFile(f, g_buf, size, &rd, NULL);
    CloseHandle(f);
    *ppData = g_buf;
    *pBytes = rd;
    return 0;
}
static HRESULT STDMETHODCALLTYPE inc_Close(void *self, LPCVOID data) { return 0; }

static void *g_inc_vtbl[5] = { (void*)inc_QueryInterface, (void*)inc_AddRef, (void*)inc_Release, (void*)inc_Open, (void*)inc_Close };

int main(int argc, char **argv) {
    if (argc < 5) { fprintf(stderr, "usage: %s <file> <entry> <target> <out>\n", argv[0]); return 2; }
    HMODULE mod = LoadLibraryA("d3dcompiler_43.dll");
    if (!mod) { fprintf(stderr, "LoadLibrary failed %lu\n", GetLastError()); return 3; }
    PFN_D3DCompile fn = (PFN_D3DCompile)GetProcAddress(mod, "D3DCompile");
    if (!fn) { fprintf(stderr, "GetProcAddress failed\n"); return 4; }

    HANDLE f = CreateFileA(argv[1], GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) { fprintf(stderr, "open input failed\n"); return 5; }
    DWORD size = GetFileSize(f, NULL);
    char *data = (char*)malloc(size + 1);
    DWORD read = 0;
    ReadFile(f, data, size, &read, NULL);
    data[size] = 0; CloseHandle(f);

    IncludeImpl inc;
    inc.lpVtbl = g_inc_vtbl;
    strncpy(inc.base, argv[1], sizeof(inc.base) - 1);
    inc.base[sizeof(inc.base) - 1] = 0;
    char *slash = strrchr(inc.base, "/");
    char *bslash = strrchr(inc.base, "\\");
    if (bslash && (!slash || bslash > slash)) slash = bslash;
    if (slash) *slash = 0; else inc.base[0] = 0;

    void *code = NULL, *err = NULL;
    HRESULT hr = fn(data, size, argv[1], NULL, &inc, argv[2], argv[3], 0x8000, 0, &code, &err);
    if (FAILED(hr)) {
        fprintf(stderr, "compile failed hr=0x%08lx\n", (unsigned long)hr);
        if (err) {
            IBlob *b = (IBlob*)err;
            void **vt = (void**)b->lpVtbl;
            void *(*getptr)(void*) = (void *(*)(void*))vt[3];
            size_t (*getsize)(void*) = (size_t (*)(void*))vt[4];
            fwrite(getptr(b), 1, getsize(b), stderr);
        }
        return 6;
    }
    IBlob *b = (IBlob*)code;
    void **vt = (void**)b->lpVtbl;
    void *(*getptr)(void*) = (void *(*)(void*))vt[3];
    size_t (*getsize)(void*) = (size_t (*)(void*))vt[4];
    void *ptr = getptr(b); size_t blob_size = getsize(b);
    FILE *out = fopen(argv[4], "wb");
    fwrite(ptr, 1, blob_size, out); fclose(out);
    printf("ok %s %s -> %s (%u bytes)\n", argv[2], argv[3], argv[4], (unsigned)blob_size);
    return 0;
}
