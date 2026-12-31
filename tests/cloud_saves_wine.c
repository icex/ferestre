/*
 * A game for tests/cloud_saves_wine.py: reads its saves through XGameSave as a
 * GDK title does, writes down what it found, and saves.
 *
 *   cloud_saves_wine.exe <SCID> <folder>
 *
 * <folder>/found.txt gets "<number>\t<container>\t<blob>" for each blob, whose
 * content is in <folder>/<number>. Then the commands in <folder>/do.txt are done,
 * one on a line, with the parts between tabs:
 *
 *   write <container> <blob> <file in the folder>
 *   drop <container> <blob>
 *   delete <container>
 *
 * Built like xgr_tests.c, see run-tests.sh. Exit status 0: all of it worked.
 */

#define COBJMACROS
#include <windows.h>
#include <initguid.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "xuser.h"
#include "xgamesave.h"

static IXGameSaveImpl3 *saves;
static char log_path[1024];

/* What happened goes to <folder>/log.txt: Proton may not pass a console on. */
static void say( const char *what, HRESULT hr )
{
    FILE *file = fopen( log_path, "ab" );
    if (!file) return;
    fprintf( file, "%s: 0x%08lx\n", what, hr );
    fclose( file );
}

static void end( int status )
{
    TerminateProcess( GetCurrentProcess(), status );
}

static void must( const char *what, HRESULT hr )
{
    say( what, hr );
    if (FAILED(hr)) end( 1 );
}

struct names { unsigned int count; char name[64][300]; UINT32 size[64]; };

static BOOLEAN __stdcall add_container( const XGameSaveContainerInfo *info, void *context )
{
    struct names *names = context;
    if (names->count == 64) end( 2 );
    snprintf( names->name[names->count++], 300, "%s", info->name );
    return TRUE;
}

static BOOLEAN __stdcall add_blob( const XGameSaveBlobInfo *info, void *context )
{
    struct names *names = context;
    if (names->count == 64) end( 2 );
    names->size[names->count] = info->size;
    snprintf( names->name[names->count++], 300, "%s", info->name );
    return TRUE;
}

static FILE *open_file( const char *folder, const char *name, const char *how )
{
    char path[1024];
    FILE *file;
    snprintf( path, sizeof(path), "%s\\%s", folder, name );
    if (!(file = fopen( path, how ))) { say( path, E_FAIL ); end( 2 ); }
    return file;
}

static void write_down( XGameSaveProviderHandle provider, const char *folder )
{
    static struct names containers, blobs;
    FILE *found = open_file( folder, "found.txt", "wb" ), *out;
    unsigned int i, j, number = 0;
    char name[16];

    must( "enumerate containers", IXGameSaveImpl3_XGameSaveEnumerateContainerInfo( saves, provider, &containers, add_container ) );
    for (i = 0; i < containers.count; i++)
    {
        XGameSaveContainerHandle container;
        must( "open container", IXGameSaveImpl3_XGameSaveCreateContainer( saves, provider, containers.name[i], &container ) );
        blobs.count = 0;
        must( "enumerate blobs", IXGameSaveImpl3_XGameSaveEnumerateBlobInfo( saves, container, &blobs, add_blob ) );
        for (j = 0; j < blobs.count; j++)
        {
            const char *wanted = blobs.name[j];
            SIZE_T room = sizeof(XGameSaveBlob) + strlen( wanted ) + 64 + blobs.size[j];
            XGameSaveBlob *blob = malloc( room );
            UINT32 count = 1;
            must( "read blob", IXGameSaveImpl3_XGameSaveReadBlobData( saves, container, &wanted, &count, room, blob ) );
            if (count != 1 || strcmp( blob->info.name, wanted )) must( "the blob that was asked for", E_FAIL );
            snprintf( name, sizeof(name), "%u", number );
            out = open_file( folder, name, "wb" );
            fwrite( blob->data, 1, blob->info.size, out );
            fclose( out );
            fprintf( found, "%u\t%s\t%s\n", number++, containers.name[i], wanted );
            free( blob );
        }
        IXGameSaveImpl3_XGameSaveCloseContainer( saves, container );
    }
    fclose( found );
}

static void change( XGameSaveProviderHandle provider, const char *folder )
{
    FILE *commands = open_file( folder, "do.txt", "rb" ), *in;
    char line[1024];

    while (fgets( line, sizeof(line), commands ))
    {
        const char *what = strtok( line, "\t\r\n" ), *container_name = strtok( NULL, "\t\r\n" );
        const char *blob = strtok( NULL, "\t\r\n" ), *file = strtok( NULL, "\t\r\n" );
        XGameSaveContainerHandle container;
        XGameSaveUpdateHandle update;

        if (!what) continue;
        if (!strcmp( what, "delete" ))
        {
            must( "delete container", IXGameSaveImpl3_XGameSaveDeleteContainer( saves, provider, container_name ) );
            continue;
        }
        must( "open container", IXGameSaveImpl3_XGameSaveCreateContainer( saves, provider, container_name, &container ) );
        must( "create update", IXGameSaveImpl3_XGameSaveCreateUpdate( saves, container, "Changed by the game", &update ) );
        if (!strcmp( what, "drop" ))
            must( "drop blob", IXGameSaveImpl3_XGameSaveSubmitBlobDelete( saves, update, blob ) );
        else
        {
            static UINT8 data[8 << 20];
            SIZE_T size;
            in = open_file( folder, file, "rb" );
            size = fread( data, 1, sizeof(data), in );
            fclose( in );
            must( "write blob", IXGameSaveImpl3_XGameSaveSubmitBlobWrite( saves, update, blob, data, size ) );
        }
        must( "submit update", IXGameSaveImpl3_XGameSaveSubmitUpdate( saves, update ) );
        IXGameSaveImpl3_XGameSaveCloseUpdate( saves, update );
        IXGameSaveImpl3_XGameSaveCloseContainer( saves, container );
    }
    fclose( commands );
}

int main( int argc, char **argv )
{
    HRESULT (WINAPI *init)( UINT64, UINT64 );
    HRESULT (WINAPI *query)( REFCLSID, REFIID, void ** );
    HMODULE runtime;
    XGameSaveProviderHandle provider;
    XUserHandle user = NULL;
    XAsyncBlock async = { 0 };
    IXUserImpl *users;

    if (argc != 3) return 2;
    snprintf( log_path, sizeof(log_path), "%s\\log.txt", argv[2] );
    if (!(runtime = LoadLibraryA( "xgameruntime.dll" ))) { say( "no runtime", E_FAIL ); return 2; }
    init = (void *)GetProcAddress( runtime, "InitializeApiImpl" );
    query = (void *)GetProcAddress( runtime, "QueryApiImpl" );
    if (!init || !query) return 2;
    init( 10002, 7822 );
    must( "users", query( &CLSID_XUserImpl, &IID_IXUserImpl, (void **)&users ) );
    must( "saves", query( &CLSID_XGameSaveImpl, &IID_IXGameSaveImpl3, (void **)&saves ) );
    must( "add user", IXUserImpl_XUserAddAsync( users, XUserAddOptions_AddDefaultUserSilently, &async ) );
    must( "the user", IXUserImpl_XUserAddResult( users, &async, &user ) );
    must( "save provider", IXGameSaveImpl3_XGameSaveInitializeProvider( saves, user, argv[1], FALSE, &provider ) );
    write_down( provider, argv[2] );
    change( provider, argv[2] );
    IXGameSaveImpl3_XGameSaveCloseProvider( saves, provider );
    say( "done", S_OK );
    end( 0 );
    return 0;
}
