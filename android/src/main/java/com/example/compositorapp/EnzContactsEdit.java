package com.example.compositorapp;

import android.Manifest;
import android.content.ContentProviderOperation;
import android.content.ContentProviderResult;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.Context;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.provider.ContactsContract;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.ContactsContract.CommonDataKinds.StructuredName;
import android.provider.ContactsContract.Data;
import android.provider.ContactsContract.RawContacts;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;

/**
 * Address book editing for the phone services (org.enzim.Phone1.Contacts). New contacts go to
 * the phone's local address book (no account), like a stock dialer's "save to phone".
 *
 *   contacts.entries            [{id, name, number, label}] (id = the contact's raw contact)
 *   contacts.add {name, number, label}  → {id}
 *   contacts.update {id, name, number}  ("" leaves that field as it is)
 *   contacts.delete {id}
 */
final class EnzContactsEdit {
    private EnzContactsEdit() {}

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        boolean write = !what.equals("entries") && !what.equals("ringtone_get");
        String perm = write ? Manifest.permission.WRITE_CONTACTS : Manifest.permission.READ_CONTACTS;
        if (c.checkSelfPermission(perm) != PackageManager.PERMISSION_GRANTED) {
            return EnzServices.fail("contacts permission not granted");
        }
        ContentResolver cr = c.getContentResolver();
        switch (what) {
            case "entries":
                return entries(cr);
            case "add":
                return add(cr, r.optString("name").trim(), r.optString("number").trim(), r.optString("label").trim());
            case "update":
                return update(cr, r.optLong("id", -1), r.optString("name").trim(), r.optString("number").trim());
            case "delete": {
                long id = r.optLong("id", -1);
                if (id < 0) return EnzServices.fail("no such contact");
                int n = cr.delete(ContentUris.withAppendedId(RawContacts.CONTENT_URI, id), null, null);
                return n > 0 ? EnzServices.ok() : EnzServices.fail("no such contact");
            }
            case "ringtone_get":
            case "ringtone": {
                // the contact with this number (Android's lookup: any spelling of it)
                String number = r.optString("number").trim();
                if (number.isEmpty()) return EnzServices.fail("no number");
                android.net.Uri look = android.net.Uri.withAppendedPath(android.provider.ContactsContract.PhoneLookup.CONTENT_FILTER_URI, android.net.Uri.encode(number));
                long id = -1;
                String current = null;
                try (android.database.Cursor q = cr.query(look, new String[] {android.provider.ContactsContract.PhoneLookup._ID, android.provider.ContactsContract.PhoneLookup.CUSTOM_RINGTONE}, null, null, null)) {
                    if (q != null && q.moveToFirst()) {
                        id = q.getLong(0);
                        current = q.getString(1);
                    }
                }
                if (id < 0) return EnzServices.fail("not a contact");
                if (what.equals("ringtone_get")) {
                    JSONObject o = EnzServices.ok();
                    o.put("uri", current == null ? "" : current);
                    return o;
                }
                // "" (or none): the phone's ringtone again
                String uri = r.optString("uri", "");
                android.content.ContentValues v = new android.content.ContentValues();
                if (uri.isEmpty()) v.putNull(android.provider.ContactsContract.Contacts.CUSTOM_RINGTONE);
                else v.put(android.provider.ContactsContract.Contacts.CUSTOM_RINGTONE, uri);
                int n = cr.update(ContentUris.withAppendedId(android.provider.ContactsContract.Contacts.CONTENT_URI, id), v, null, null);
                return n > 0 ? EnzServices.ok() : EnzServices.fail("couldn't change the contact");
            }
            default:
                return EnzServices.fail("unknown contacts op " + what);
        }
    }

    private static JSONObject entries(ContentResolver cr) throws Exception {
        JSONArray a = new JSONArray();
        String[] proj = {Phone.RAW_CONTACT_ID, Phone.DISPLAY_NAME, Phone.NUMBER, Phone.TYPE, Phone.LABEL};
        try (Cursor cu = cr.query(Phone.CONTENT_URI, proj, null, null, Phone.DISPLAY_NAME + " COLLATE NOCASE")) {
            while (cu != null && cu.moveToNext()) {
                JSONObject o = new JSONObject();
                o.put("id", cu.getLong(0));
                o.put("name", cu.isNull(1) ? "" : cu.getString(1));
                o.put("number", cu.isNull(2) ? "" : cu.getString(2));
                int t = cu.getInt(3);
                o.put("label", t == Phone.TYPE_CUSTOM && !cu.isNull(4) ? cu.getString(4) : typeName(t));
                a.put(o);
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("entries", a);
        return o;
    }

    private static String typeName(int t) {
        switch (t) {
            case Phone.TYPE_MOBILE: return "mobile";
            case Phone.TYPE_HOME: return "home";
            case Phone.TYPE_WORK: return "work";
            default: return "other";
        }
    }

    private static int typeOf(String label) {
        switch (label.toLowerCase()) {
            case "home": return Phone.TYPE_HOME;
            case "work": return Phone.TYPE_WORK;
            case "other": return Phone.TYPE_OTHER;
            default: return Phone.TYPE_MOBILE;
        }
    }

    private static JSONObject add(ContentResolver cr, String name, String number, String label) throws Exception {
        if (name.isEmpty() && number.isEmpty()) return EnzServices.fail("name or number needed");
        ArrayList<ContentProviderOperation> ops = new ArrayList<>();
        ops.add(ContentProviderOperation.newInsert(RawContacts.CONTENT_URI)
                .withValue(RawContacts.ACCOUNT_TYPE, null)
                .withValue(RawContacts.ACCOUNT_NAME, null)
                .build());
        if (!name.isEmpty()) {
            ops.add(ContentProviderOperation.newInsert(Data.CONTENT_URI)
                    .withValueBackReference(Data.RAW_CONTACT_ID, 0)
                    .withValue(Data.MIMETYPE, StructuredName.CONTENT_ITEM_TYPE)
                    .withValue(StructuredName.DISPLAY_NAME, name)
                    .build());
        }
        if (!number.isEmpty()) {
            ops.add(ContentProviderOperation.newInsert(Data.CONTENT_URI)
                    .withValueBackReference(Data.RAW_CONTACT_ID, 0)
                    .withValue(Data.MIMETYPE, Phone.CONTENT_ITEM_TYPE)
                    .withValue(Phone.NUMBER, number)
                    .withValue(Phone.TYPE, typeOf(label))
                    .build());
        }
        ContentProviderResult[] res = cr.applyBatch(ContactsContract.AUTHORITY, ops);
        long id = res.length > 0 && res[0].uri != null ? ContentUris.parseId(res[0].uri) : -1;
        if (id < 0) return EnzServices.fail("could not save the contact");
        JSONObject o = EnzServices.ok();
        o.put("id", id);
        return o;
    }

    private static JSONObject update(ContentResolver cr, long id, String name, String number) throws Exception {
        if (id < 0) return EnzServices.fail("no such contact");
        ArrayList<ContentProviderOperation> ops = new ArrayList<>();
        if (!name.isEmpty()) {
            ops.add(upsert(cr, id, StructuredName.CONTENT_ITEM_TYPE, StructuredName.DISPLAY_NAME, name));
        }
        if (!number.isEmpty()) {
            ops.add(upsert(cr, id, Phone.CONTENT_ITEM_TYPE, Phone.NUMBER, number));
        }
        if (ops.isEmpty()) return EnzServices.ok();
        cr.applyBatch(ContactsContract.AUTHORITY, ops);
        return EnzServices.ok();
    }

    /** Update the raw contact's first row of `mime`, or add one */
    private static ContentProviderOperation upsert(ContentResolver cr, long rawId, String mime, String col, String value) {
        Long dataId = null;
        try (Cursor cu = cr.query(Data.CONTENT_URI, new String[]{Data._ID},
                Data.RAW_CONTACT_ID + "=? AND " + Data.MIMETYPE + "=?",
                new String[]{String.valueOf(rawId), mime}, null)) {
            if (cu != null && cu.moveToFirst()) dataId = cu.getLong(0);
        }
        if (dataId != null) {
            Uri u = ContentUris.withAppendedId(Data.CONTENT_URI, dataId);
            return ContentProviderOperation.newUpdate(u).withValue(col, value).build();
        }
        ContentProviderOperation.Builder b = ContentProviderOperation.newInsert(Data.CONTENT_URI)
                .withValue(Data.RAW_CONTACT_ID, rawId)
                .withValue(Data.MIMETYPE, mime)
                .withValue(col, value);
        if (mime.equals(Phone.CONTENT_ITEM_TYPE)) b.withValue(Phone.TYPE, Phone.TYPE_MOBILE);
        return b.build();
    }
}
