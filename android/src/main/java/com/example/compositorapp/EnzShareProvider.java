package com.example.compositorapp;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.Locale;

/**
 * Files enzUI shares with an Android app (EnzShare.send): the shared folder's share-out/, read
 * only. Not exported: an app reaches a file only through the grant that came with the share.
 */
public final class EnzShareProvider extends ContentProvider {
    @Override
    public boolean onCreate() {
        return true;
    }

    private File file(Uri uri) throws FileNotFoundException {
        if (getContext() == null || uri.getPath() == null) throw new FileNotFoundException(String.valueOf(uri));
        try {
            File dir = EnzShare.outDir(getContext()).getCanonicalFile();
            File f = new File(dir, uri.getPath()).getCanonicalFile();
            if (!f.getPath().startsWith(dir.getPath() + "/") || !f.isFile()) throw new FileNotFoundException(String.valueOf(uri));
            return f;
        } catch (IOException e) {
            throw new FileNotFoundException(String.valueOf(uri));
        }
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new FileNotFoundException("read only");
        return ParcelFileDescriptor.open(file(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String s, String[] a, String o) {
        File f;
        try {
            f = file(uri);
        } catch (FileNotFoundException e) {
            return null;
        }
        // (the name: the copies are "<n>_<name>", the app sees the name)
        String name = f.getName().replaceFirst("^[0-9]+_[0-9]+_", "");
        String[] cols = projection != null ? projection : new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        MatrixCursor c = new MatrixCursor(cols);
        Object[] row = new Object[cols.length];
        for (int k = 0; k < cols.length; k++) {
            if (OpenableColumns.DISPLAY_NAME.equals(cols[k])) row[k] = name;
            else if (OpenableColumns.SIZE.equals(cols[k])) row[k] = f.length();
        }
        c.addRow(row);
        return c;
    }

    @Override
    public String getType(Uri uri) {
        String name = uri.getLastPathSegment();
        int dot = name != null ? name.lastIndexOf('.') : -1;
        String t = dot >= 0 ? MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substring(dot + 1).toLowerCase(Locale.ROOT)) : null;
        return t != null ? t : "application/octet-stream";
    }

    @Override
    public Uri insert(Uri u, ContentValues v) {
        return null;
    }

    @Override
    public int delete(Uri u, String s, String[] a) {
        return 0;
    }

    @Override
    public int update(Uri u, ContentValues v, String s, String[] a) {
        return 0;
    }
}
