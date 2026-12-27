// Compiles GPUI's Direct3D shaders with d3dcompiler_47.dll, which is part of Windows.
// Only needed after a change to shaders.hlsl. In Wine, put Microsoft's DLL beside the program and
// set WINEDLLOVERRIDES=d3dcompiler_47=n, since Wine's own can't read these shaders.
//
//   x86_64-w64-mingw32-gcc tools/compile_shaders.c -o compile_shaders.exe
//   compile_shaders.exe vendor\gpui_renderer_d3d11\src\shaders.hlsl vendor\gpui_renderer_d3d11\compiled
#include <d3dcommon.h>
#include <stdio.h>
#include <stdlib.h>
#include <windows.h>

typedef HRESULT(WINAPI *Compile)(const void *, SIZE_T, const char *, const void *, void *,
                                 const char *, const char *, UINT, UINT, ID3DBlob **, ID3DBlob **);

int main(int argc, char **argv) {
    static const char *modules[] = {"quad",          "opaque_quad",       "shadow",
                                    "underline",     "path_tile",         "monochrome_sprite",
                                    "subpixel_sprite", "polychrome_sprite"};
    static const char *stages[][3] = {{"vertex", "vs_4_1", "vs"}, {"fragment", "ps_4_1", "ps"}};
    if (argc != 3) return puts("usage: compile_shaders shaders.hlsl folder"), 2;
    FILE *file = fopen(argv[1], "rb");
    if (!file) return puts("can't open the source"), 1;
    static char source[1 << 20];
    size_t length = fread(source, 1, sizeof source, file);
    fclose(file);
    Compile compile = (Compile)(void *)GetProcAddress(LoadLibraryA("d3dcompiler_47.dll"), "D3DCompile");
    for (int ix = 0; ix < 16; ix++) {
        const char **stage = stages[ix % 2];
        char entry[64], path[MAX_PATH];
        snprintf(entry, sizeof entry, "%s_%s", modules[ix / 2], stage[0]);
        snprintf(path, sizeof path, "%s/%s_%s.cso", argv[2], modules[ix / 2], stage[2]);
        ID3DBlob *code = NULL, *errors = NULL;
        // Level 3 optimization, as in GPUI's own build script.
        HRESULT result = compile(source, length, NULL, NULL, NULL, entry, stage[1], 1 << 15, 0, &code, &errors);
        if (FAILED(result)) {
            printf("%s: %s\n", entry, errors ? (char *)errors->lpVtbl->GetBufferPointer(errors) : "failed");
            return 1;
        }
        file = fopen(path, "wb");
        if (!file) return puts("can't write the result"), 1;
        fwrite(code->lpVtbl->GetBufferPointer(code), 1, code->lpVtbl->GetBufferSize(code), file);
        fclose(file);
    }
    puts("16 shaders compiled");
    return 0;
}
