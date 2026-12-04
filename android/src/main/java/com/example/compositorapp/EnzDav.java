package com.example.compositorapp;

import android.accounts.Account;
import android.accounts.AccountManager;
import android.content.ContentProviderOperation;
import android.content.ContentProviderResult;
import android.content.ContentResolver;
import android.content.ContentUris;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.provider.CalendarContract;
import android.provider.CalendarContract.Calendars;
import android.provider.CalendarContract.Events;
import android.provider.CalendarContract.Reminders;
import android.provider.ContactsContract;
import android.provider.ContactsContract.CommonDataKinds.Email;
import android.provider.ContactsContract.CommonDataKinds.Event;
import android.provider.ContactsContract.CommonDataKinds.Note;
import android.provider.ContactsContract.CommonDataKinds.Organization;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.ContactsContract.CommonDataKinds.Photo;
import android.provider.ContactsContract.CommonDataKinds.StructuredName;
import android.provider.ContactsContract.CommonDataKinds.StructuredPostal;
import android.provider.ContactsContract.CommonDataKinds.Website;
import android.provider.ContactsContract.Data;
import android.provider.ContactsContract.RawContacts;
import android.util.Base64;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;

/**
 * Contacts and calendars synced with CalDAV / CardDAV servers (the Linux service enzui-dav does the
 * syncing; this writes Android's contacts and calendar stores as their sync adapter, under an
 * account of type org.enzim.dav, so Phone, Messages and Android apps see them). Removing the
 * account removes everything synced under it.
 *
 *   dav.accounts                                   [names], and the phone's time zone
 *   dav.account_add {account} / dav.account_remove {account}
 *   dav.contacts {account, full}                   [{id, href, etag, dirty, deleted, contact?}]
 *                                                  (contact for changed ones, or all when full)
 *   dav.contact_put {account, id?, href, etag, orig, contact} → {id}   (written as the server has it;
 *                                                  orig: the server's text, kept for fields the phone lacks)
 *   dav.contact_clean {id, href, etag, orig?}      uploaded: no longer changed
 *   dav.contact_delete {id}
 *   dav.calendars {account}                        [{id, url, name, color, token}]
 *   dav.calendar_put {account, id?, url, name, color, token, readonly} → {id}
 *   dav.calendar_delete {id}
 *   dav.events {calendar, full}                    [{id, href, etag, dirty, deleted, event?}]
 *   dav.event_put {calendar, id?, href, etag, orig, event} → {id}
 *   dav.event_clean {id, href, etag, orig?} / dav.event_delete {id}
 *
 * contact: {display, given, family, middle, prefix, suffix, company, title, note, birthday,
 *           phones:[{value, type}], emails:[{value, type}], urls:[value],
 *           addresses:[{street, city, region, postcode, country, type}], photo (base64)}
 * event:   {title, description, location, start (ms), end (ms), duration, all_day, tz, rrule,
 *           exdate, uid, reminders:[minutes before]}
 */
final class EnzDav {
    static final String TYPE = "org.enzim.dav";

    private EnzDav() {}

    private static Uri asAdapter(Uri u, String account) {
        return u.buildUpon()
                .appendQueryParameter(ContactsContract.CALLER_IS_SYNCADAPTER, "true")
                .appendQueryParameter(RawContacts.ACCOUNT_NAME, account)
                .appendQueryParameter(RawContacts.ACCOUNT_TYPE, TYPE)
                .build();
    }

    private static Uri calAdapter(Uri u, String account) {
        return u.buildUpon()
                .appendQueryParameter(CalendarContract.CALLER_IS_SYNCADAPTER, "true")
                .appendQueryParameter(Calendars.ACCOUNT_NAME, account)
                .appendQueryParameter(Calendars.ACCOUNT_TYPE, TYPE)
                .build();
    }

    static JSONObject handle(Context c, String what, JSONObject r) throws Exception {
        ContentResolver cr = c.getContentResolver();
        String account = r.optString("account");
        switch (what) {
            case "accounts": {
                JSONArray a = new JSONArray();
                for (Account x : AccountManager.get(c).getAccountsByType(TYPE)) a.put(x.name);
                JSONObject o = EnzServices.ok();
                o.put("accounts", a);
                o.put("tz", java.util.TimeZone.getDefault().getID());
                return o;
            }
            case "account_add": {
                if (account.isEmpty()) return EnzServices.fail("no account name");
                Account a = new Account(account, TYPE);
                AccountManager.get(c).addAccountExplicitly(a, null, null);
                // its contacts show in contact lists (it has no groups)
                ContentValues v = new ContentValues();
                v.put(ContactsContract.Settings.ACCOUNT_NAME, account);
                v.put(ContactsContract.Settings.ACCOUNT_TYPE, TYPE);
                v.put(ContactsContract.Settings.UNGROUPED_VISIBLE, 1);
                v.put(ContactsContract.Settings.SHOULD_SYNC, 1);
                try {
                    cr.insert(asAdapter(ContactsContract.Settings.CONTENT_URI, account), v);
                } catch (Throwable ignored) {
                    // (already there)
                }
                return EnzServices.ok();
            }
            case "account_remove": {
                if (account.isEmpty()) return EnzServices.fail("no account name");
                Account a = new Account(account, TYPE);
                // (the providers drop the account's contacts and calendars with it; also directly,
                // so nothing is left if that runs late)
                cr.delete(asAdapter(RawContacts.CONTENT_URI, account), RawContacts.ACCOUNT_TYPE + "=? AND " + RawContacts.ACCOUNT_NAME + "=?", new String[] {TYPE, account});
                cr.delete(calAdapter(Calendars.CONTENT_URI, account), Calendars.ACCOUNT_TYPE + "=? AND " + Calendars.ACCOUNT_NAME + "=?", new String[] {TYPE, account});
                AccountManager.get(c).removeAccountExplicitly(a);
                return EnzServices.ok();
            }
            case "contacts":
                return contacts(cr, account, r.optBoolean("full"));
            case "contact_put":
                return contactPut(cr, account, r);
            case "contact_clean": {
                ContentValues v = new ContentValues();
                v.put(RawContacts.SOURCE_ID, r.optString("href"));
                v.put(RawContacts.SYNC1, r.optString("etag"));
                if (r.has("orig")) v.put(RawContacts.SYNC2, r.optString("orig"));
                v.put(RawContacts.DIRTY, 0);
                cr.update(asAdapter(ContentUris.withAppendedId(RawContacts.CONTENT_URI, r.optLong("id")), account), v, null, null);
                return EnzServices.ok();
            }
            case "contact_delete":
                cr.delete(asAdapter(ContentUris.withAppendedId(RawContacts.CONTENT_URI, r.optLong("id")), account), null, null);
                return EnzServices.ok();
            case "calendars":
                return calendars(cr, account);
            case "calendar_put":
                return calendarPut(cr, account, r);
            case "calendar_delete":
                cr.delete(calAdapter(ContentUris.withAppendedId(Calendars.CONTENT_URI, r.optLong("id")), account), null, null);
                return EnzServices.ok();
            case "events":
                return events(cr, r.optLong("calendar"), r.optBoolean("full"));
            case "event_put":
                return eventPut(cr, account, r);
            case "event_clean": {
                ContentValues v = new ContentValues();
                v.put(Events._SYNC_ID, r.optString("href"));
                v.put(Events.SYNC_DATA1, r.optString("etag"));
                if (r.has("orig")) v.put(Events.SYNC_DATA2, r.optString("orig"));
                v.put(Events.DIRTY, 0);
                cr.update(calAdapter(ContentUris.withAppendedId(Events.CONTENT_URI, r.optLong("id")), account), v, null, null);
                return EnzServices.ok();
            }
            case "event_delete":
                cr.delete(calAdapter(ContentUris.withAppendedId(Events.CONTENT_URI, r.optLong("id")), account), null, null);
                return EnzServices.ok();
            default:
                return EnzServices.fail("unknown dav op " + what);
        }
    }

    // ---- contacts ----

    private static JSONObject contacts(ContentResolver cr, String account, boolean full) throws Exception {
        JSONArray out = new JSONArray();
        String[] proj = {RawContacts._ID, RawContacts.SOURCE_ID, RawContacts.SYNC1, RawContacts.DIRTY, RawContacts.DELETED, RawContacts.SYNC2};
        try (Cursor cu = cr.query(asAdapter(RawContacts.CONTENT_URI, account), proj,
                RawContacts.ACCOUNT_TYPE + "=? AND " + RawContacts.ACCOUNT_NAME + "=?", new String[] {TYPE, account}, null)) {
            while (cu != null && cu.moveToNext()) {
                JSONObject o = new JSONObject();
                long id = cu.getLong(0);
                boolean dirty = cu.getInt(3) != 0, deleted = cu.getInt(4) != 0;
                o.put("id", id);
                o.put("href", cu.isNull(1) ? "" : cu.getString(1));
                o.put("etag", cu.isNull(2) ? "" : cu.getString(2));
                o.put("dirty", dirty);
                o.put("deleted", deleted);
                if ((full || dirty) && !deleted) {
                    o.put("contact", readContact(cr, id));
                    o.put("orig", cu.isNull(5) ? "" : cu.getString(5));
                }
                out.put(o);
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    private static String phoneType(int t) {
        switch (t) {
            case Phone.TYPE_MOBILE: return "mobile";
            case Phone.TYPE_HOME: return "home";
            case Phone.TYPE_WORK: return "work";
            case Phone.TYPE_MAIN: return "main";
            case Phone.TYPE_FAX_WORK:
            case Phone.TYPE_FAX_HOME: return "fax";
            case Phone.TYPE_PAGER: return "pager";
            default: return "other";
        }
    }

    private static int phoneType(String t) {
        switch (t) {
            case "mobile": return Phone.TYPE_MOBILE;
            case "home": return Phone.TYPE_HOME;
            case "work": return Phone.TYPE_WORK;
            case "main": return Phone.TYPE_MAIN;
            case "fax": return Phone.TYPE_FAX_WORK;
            case "pager": return Phone.TYPE_PAGER;
            default: return Phone.TYPE_OTHER;
        }
    }

    private static String placeType(int t, int home, int work) {
        return t == home ? "home" : t == work ? "work" : "other";
    }

    private static JSONObject readContact(ContentResolver cr, long raw) throws Exception {
        JSONObject k = new JSONObject();
        JSONArray phones = new JSONArray(), emails = new JSONArray(), urls = new JSONArray(), addrs = new JSONArray();
        try (Cursor cu = cr.query(Data.CONTENT_URI, null, Data.RAW_CONTACT_ID + "=?", new String[] {String.valueOf(raw)}, null)) {
            while (cu != null && cu.moveToNext()) {
                String mime = cu.getString(cu.getColumnIndexOrThrow(Data.MIMETYPE));
                java.util.function.Function<String, String> col = name -> {
                    int i = cu.getColumnIndex(name);
                    return i < 0 || cu.isNull(i) ? "" : cu.getString(i);
                };
                switch (mime) {
                    case StructuredName.CONTENT_ITEM_TYPE:
                        k.put("display", col.apply(StructuredName.DISPLAY_NAME));
                        k.put("given", col.apply(StructuredName.GIVEN_NAME));
                        k.put("family", col.apply(StructuredName.FAMILY_NAME));
                        k.put("middle", col.apply(StructuredName.MIDDLE_NAME));
                        k.put("prefix", col.apply(StructuredName.PREFIX));
                        k.put("suffix", col.apply(StructuredName.SUFFIX));
                        break;
                    case Phone.CONTENT_ITEM_TYPE:
                        phones.put(new JSONObject().put("value", col.apply(Phone.NUMBER)).put("type", phoneType(cu.getInt(cu.getColumnIndexOrThrow(Phone.TYPE)))));
                        break;
                    case Email.CONTENT_ITEM_TYPE:
                        emails.put(new JSONObject().put("value", col.apply(Email.ADDRESS))
                                .put("type", placeType(cu.getInt(cu.getColumnIndexOrThrow(Email.TYPE)), Email.TYPE_HOME, Email.TYPE_WORK)));
                        break;
                    case Website.CONTENT_ITEM_TYPE:
                        urls.put(col.apply(Website.URL));
                        break;
                    case StructuredPostal.CONTENT_ITEM_TYPE:
                        addrs.put(new JSONObject()
                                .put("street", col.apply(StructuredPostal.STREET))
                                .put("city", col.apply(StructuredPostal.CITY))
                                .put("region", col.apply(StructuredPostal.REGION))
                                .put("postcode", col.apply(StructuredPostal.POSTCODE))
                                .put("country", col.apply(StructuredPostal.COUNTRY))
                                .put("type", placeType(cu.getInt(cu.getColumnIndexOrThrow(StructuredPostal.TYPE)), StructuredPostal.TYPE_HOME, StructuredPostal.TYPE_WORK)));
                        break;
                    case Organization.CONTENT_ITEM_TYPE:
                        k.put("company", col.apply(Organization.COMPANY));
                        k.put("title", col.apply(Organization.TITLE));
                        break;
                    case Note.CONTENT_ITEM_TYPE:
                        k.put("note", col.apply(Note.NOTE));
                        break;
                    case Event.CONTENT_ITEM_TYPE:
                        if (cu.getInt(cu.getColumnIndexOrThrow(Event.TYPE)) == Event.TYPE_BIRTHDAY) k.put("birthday", col.apply(Event.START_DATE));
                        break;
                    case Photo.CONTENT_ITEM_TYPE: {
                        byte[] b = cu.getBlob(cu.getColumnIndexOrThrow(Photo.PHOTO));
                        if (b != null) k.put("photo", Base64.encodeToString(b, Base64.NO_WRAP));
                        break;
                    }
                    default:
                        break;
                }
            }
        }
        k.put("phones", phones);
        k.put("emails", emails);
        k.put("urls", urls);
        k.put("addresses", addrs);
        return k;
    }

    private static ContentProviderOperation.Builder row(Uri data, String mime, long raw, int backRef) {
        ContentProviderOperation.Builder b = ContentProviderOperation.newInsert(data).withValue(Data.MIMETYPE, mime);
        return raw >= 0 ? b.withValue(Data.RAW_CONTACT_ID, raw) : b.withValueBackReference(Data.RAW_CONTACT_ID, backRef);
    }

    private static JSONObject contactPut(ContentResolver cr, String account, JSONObject r) throws Exception {
        JSONObject k = r.optJSONObject("contact");
        if (k == null) return EnzServices.fail("no contact");
        long id = r.optLong("id", -1);
        Uri raws = asAdapter(RawContacts.CONTENT_URI, account);
        Uri data = asAdapter(Data.CONTENT_URI, account);
        ArrayList<ContentProviderOperation> ops = new ArrayList<>();
        if (id < 0) {
            ops.add(ContentProviderOperation.newInsert(raws)
                    .withValue(RawContacts.ACCOUNT_TYPE, TYPE)
                    .withValue(RawContacts.ACCOUNT_NAME, account)
                    .withValue(RawContacts.SOURCE_ID, r.optString("href"))
                    .withValue(RawContacts.SYNC1, r.optString("etag"))
                    .withValue(RawContacts.SYNC2, r.optString("orig"))
                    .build());
        } else {
            ops.add(ContentProviderOperation.newUpdate(ContentUris.withAppendedId(raws, id))
                    .withValue(RawContacts.SOURCE_ID, r.optString("href"))
                    .withValue(RawContacts.SYNC1, r.optString("etag"))
                    .withValue(RawContacts.SYNC2, r.optString("orig"))
                    .withValue(RawContacts.DIRTY, 0)
                    .build());
            ops.add(ContentProviderOperation.newDelete(data).withSelection(Data.RAW_CONTACT_ID + "=?", new String[] {String.valueOf(id)}).build());
        }
        ops.add(row(data, StructuredName.CONTENT_ITEM_TYPE, id, 0)
                .withValue(StructuredName.DISPLAY_NAME, k.optString("display"))
                .withValue(StructuredName.GIVEN_NAME, k.optString("given"))
                .withValue(StructuredName.FAMILY_NAME, k.optString("family"))
                .withValue(StructuredName.MIDDLE_NAME, k.optString("middle"))
                .withValue(StructuredName.PREFIX, k.optString("prefix"))
                .withValue(StructuredName.SUFFIX, k.optString("suffix"))
                .build());
        JSONArray a = k.optJSONArray("phones");
        for (int i = 0; a != null && i < a.length(); i++) {
            JSONObject p = a.getJSONObject(i);
            ops.add(row(data, Phone.CONTENT_ITEM_TYPE, id, 0).withValue(Phone.NUMBER, p.optString("value")).withValue(Phone.TYPE, phoneType(p.optString("type"))).build());
        }
        a = k.optJSONArray("emails");
        for (int i = 0; a != null && i < a.length(); i++) {
            JSONObject p = a.getJSONObject(i);
            String t = p.optString("type");
            ops.add(row(data, Email.CONTENT_ITEM_TYPE, id, 0).withValue(Email.ADDRESS, p.optString("value"))
                    .withValue(Email.TYPE, t.equals("home") ? Email.TYPE_HOME : t.equals("work") ? Email.TYPE_WORK : Email.TYPE_OTHER).build());
        }
        a = k.optJSONArray("urls");
        for (int i = 0; a != null && i < a.length(); i++) {
            ops.add(row(data, Website.CONTENT_ITEM_TYPE, id, 0).withValue(Website.URL, a.getString(i)).withValue(Website.TYPE, Website.TYPE_OTHER).build());
        }
        a = k.optJSONArray("addresses");
        for (int i = 0; a != null && i < a.length(); i++) {
            JSONObject p = a.getJSONObject(i);
            String t = p.optString("type");
            ops.add(row(data, StructuredPostal.CONTENT_ITEM_TYPE, id, 0)
                    .withValue(StructuredPostal.STREET, p.optString("street"))
                    .withValue(StructuredPostal.CITY, p.optString("city"))
                    .withValue(StructuredPostal.REGION, p.optString("region"))
                    .withValue(StructuredPostal.POSTCODE, p.optString("postcode"))
                    .withValue(StructuredPostal.COUNTRY, p.optString("country"))
                    .withValue(StructuredPostal.TYPE, t.equals("home") ? StructuredPostal.TYPE_HOME : t.equals("work") ? StructuredPostal.TYPE_WORK : StructuredPostal.TYPE_OTHER)
                    .build());
        }
        if (!k.optString("company").isEmpty() || !k.optString("title").isEmpty()) {
            ops.add(row(data, Organization.CONTENT_ITEM_TYPE, id, 0).withValue(Organization.COMPANY, k.optString("company")).withValue(Organization.TITLE, k.optString("title")).build());
        }
        if (!k.optString("note").isEmpty()) ops.add(row(data, Note.CONTENT_ITEM_TYPE, id, 0).withValue(Note.NOTE, k.optString("note")).build());
        if (!k.optString("birthday").isEmpty()) {
            ops.add(row(data, Event.CONTENT_ITEM_TYPE, id, 0).withValue(Event.START_DATE, k.optString("birthday")).withValue(Event.TYPE, Event.TYPE_BIRTHDAY).build());
        }
        if (!k.optString("photo").isEmpty()) {
            try {
                byte[] b = Base64.decode(k.optString("photo"), Base64.DEFAULT);
                ops.add(row(data, Photo.CONTENT_ITEM_TYPE, id, 0).withValue(Photo.PHOTO, b).build());
            } catch (IllegalArgumentException ignored) {
                // (a photo that isn't base64: left out)
            }
        }
        ContentProviderResult[] res = cr.applyBatch(ContactsContract.AUTHORITY, ops);
        long out = id >= 0 ? id : ContentUris.parseId(res[0].uri);
        JSONObject o = EnzServices.ok();
        o.put("id", out);
        return o;
    }

    // ---- calendars ----

    private static JSONObject calendars(ContentResolver cr, String account) throws Exception {
        JSONArray out = new JSONArray();
        String[] proj = {Calendars._ID, Calendars._SYNC_ID, Calendars.CALENDAR_DISPLAY_NAME, Calendars.CALENDAR_COLOR, Calendars.CAL_SYNC1};
        try (Cursor cu = cr.query(calAdapter(Calendars.CONTENT_URI, account), proj,
                Calendars.ACCOUNT_TYPE + "=? AND " + Calendars.ACCOUNT_NAME + "=?", new String[] {TYPE, account}, null)) {
            while (cu != null && cu.moveToNext()) {
                out.put(new JSONObject()
                        .put("id", cu.getLong(0))
                        .put("url", cu.isNull(1) ? "" : cu.getString(1))
                        .put("name", cu.isNull(2) ? "" : cu.getString(2))
                        .put("color", cu.getInt(3))
                        .put("token", cu.isNull(4) ? "" : cu.getString(4)));
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    private static JSONObject calendarPut(ContentResolver cr, String account, JSONObject r) throws Exception {
        ContentValues v = new ContentValues();
        v.put(Calendars._SYNC_ID, r.optString("url"));
        v.put(Calendars.NAME, r.optString("url"));
        v.put(Calendars.CALENDAR_DISPLAY_NAME, r.optString("name"));
        v.put(Calendars.CALENDAR_COLOR, r.optInt("color", 0xff3a7bd5));
        v.put(Calendars.CAL_SYNC1, r.optString("token"));
        v.put(Calendars.CALENDAR_ACCESS_LEVEL, r.optBoolean("readonly") ? Calendars.CAL_ACCESS_READ : Calendars.CAL_ACCESS_OWNER);
        long id = r.optLong("id", -1);
        if (id >= 0) {
            cr.update(calAdapter(ContentUris.withAppendedId(Calendars.CONTENT_URI, id), account), v, null, null);
        } else {
            v.put(Calendars.ACCOUNT_NAME, account);
            v.put(Calendars.ACCOUNT_TYPE, TYPE);
            v.put(Calendars.OWNER_ACCOUNT, account);
            v.put(Calendars.VISIBLE, 1);
            v.put(Calendars.SYNC_EVENTS, 1);
            v.put(Calendars.CALENDAR_TIME_ZONE, java.util.TimeZone.getDefault().getID());
            v.put(Calendars.ALLOWED_REMINDERS, Reminders.METHOD_DEFAULT + "," + Reminders.METHOD_ALERT);
            Uri u = cr.insert(calAdapter(Calendars.CONTENT_URI, account), v);
            if (u == null) return EnzServices.fail("Android didn't add the calendar");
            id = ContentUris.parseId(u);
        }
        JSONObject o = EnzServices.ok();
        o.put("id", id);
        return o;
    }

    private static JSONObject events(ContentResolver cr, long calendar, boolean full) throws Exception {
        JSONArray out = new JSONArray();
        String[] proj = {Events._ID, Events._SYNC_ID, Events.SYNC_DATA1, Events.DIRTY, Events.DELETED, Events.TITLE, Events.DESCRIPTION,
            Events.EVENT_LOCATION, Events.DTSTART, Events.DTEND, Events.DURATION, Events.ALL_DAY, Events.EVENT_TIMEZONE, Events.RRULE,
            Events.EXDATE, Events.UID_2445, Events.SYNC_DATA2};
        // (exceptions to a repeating event aren't synced yet: the series only)
        try (Cursor cu = cr.query(Events.CONTENT_URI, proj, Events.CALENDAR_ID + "=? AND " + Events.ORIGINAL_ID + " IS NULL", new String[] {String.valueOf(calendar)}, null)) {
            while (cu != null && cu.moveToNext()) {
                JSONObject o = new JSONObject();
                long id = cu.getLong(0);
                boolean dirty = cu.getInt(3) != 0, deleted = cu.getInt(4) != 0;
                o.put("id", id);
                o.put("href", cu.isNull(1) ? "" : cu.getString(1));
                o.put("etag", cu.isNull(2) ? "" : cu.getString(2));
                o.put("dirty", dirty);
                o.put("deleted", deleted);
                if ((full || dirty) && !deleted) {
                    JSONObject e = new JSONObject();
                    e.put("title", cu.isNull(5) ? "" : cu.getString(5));
                    e.put("description", cu.isNull(6) ? "" : cu.getString(6));
                    e.put("location", cu.isNull(7) ? "" : cu.getString(7));
                    e.put("start", cu.getLong(8));
                    if (!cu.isNull(9)) e.put("end", cu.getLong(9));
                    e.put("duration", cu.isNull(10) ? "" : cu.getString(10));
                    e.put("all_day", cu.getInt(11) != 0);
                    e.put("tz", cu.isNull(12) ? "" : cu.getString(12));
                    e.put("rrule", cu.isNull(13) ? "" : cu.getString(13));
                    e.put("exdate", cu.isNull(14) ? "" : cu.getString(14));
                    e.put("uid", cu.isNull(15) ? "" : cu.getString(15));
                    JSONArray rem = new JSONArray();
                    try (Cursor rc = cr.query(Reminders.CONTENT_URI, new String[] {Reminders.MINUTES}, Reminders.EVENT_ID + "=?", new String[] {String.valueOf(id)}, null)) {
                        while (rc != null && rc.moveToNext()) rem.put(rc.getInt(0));
                    }
                    e.put("reminders", rem);
                    o.put("event", e);
                    o.put("orig", cu.isNull(16) ? "" : cu.getString(16));
                }
                out.put(o);
            }
        }
        JSONObject o = EnzServices.ok();
        o.put("items", out);
        return o;
    }

    private static JSONObject eventPut(ContentResolver cr, String account, JSONObject r) throws Exception {
        JSONObject e = r.optJSONObject("event");
        if (e == null) return EnzServices.fail("no event");
        long id = r.optLong("id", -1);
        boolean allDay = e.optBoolean("all_day");
        String rrule = e.optString("rrule");
        ContentValues v = new ContentValues();
        v.put(Events._SYNC_ID, r.optString("href"));
        v.put(Events.SYNC_DATA1, r.optString("etag"));
        v.put(Events.SYNC_DATA2, r.optString("orig"));
        v.put(Events.DIRTY, 0);
        v.put(Events.TITLE, e.optString("title"));
        v.put(Events.DESCRIPTION, e.optString("description"));
        v.put(Events.EVENT_LOCATION, e.optString("location"));
        v.put(Events.DTSTART, e.optLong("start"));
        v.put(Events.ALL_DAY, allDay ? 1 : 0);
        v.put(Events.EVENT_TIMEZONE, allDay ? "UTC" : (e.optString("tz").isEmpty() ? java.util.TimeZone.getDefault().getID() : e.optString("tz")));
        v.put(Events.UID_2445, e.optString("uid"));
        // a repeating event has a duration, a single one an end
        if (rrule.isEmpty()) {
            v.put(Events.DTEND, e.optLong("end", e.optLong("start")));
            v.putNull(Events.DURATION);
            v.putNull(Events.RRULE);
        } else {
            v.put(Events.RRULE, rrule);
            v.put(Events.DURATION, e.optString("duration").isEmpty() ? "P0D" : e.optString("duration"));
            v.putNull(Events.DTEND);
        }
        if (e.optString("exdate").isEmpty()) v.putNull(Events.EXDATE);
        else v.put(Events.EXDATE, e.optString("exdate"));
        JSONArray rem = e.optJSONArray("reminders");
        v.put(Events.HAS_ALARM, rem != null && rem.length() > 0 ? 1 : 0);
        if (id >= 0) {
            cr.update(calAdapter(ContentUris.withAppendedId(Events.CONTENT_URI, id), account), v, null, null);
            cr.delete(calAdapter(Reminders.CONTENT_URI, account), Reminders.EVENT_ID + "=?", new String[] {String.valueOf(id)});
        } else {
            v.put(Events.CALENDAR_ID, r.optLong("calendar"));
            Uri u = cr.insert(calAdapter(Events.CONTENT_URI, account), v);
            if (u == null) return EnzServices.fail("Android didn't add the event");
            id = ContentUris.parseId(u);
        }
        for (int i = 0; rem != null && i < rem.length(); i++) {
            ContentValues rv = new ContentValues();
            rv.put(Reminders.EVENT_ID, id);
            rv.put(Reminders.MINUTES, rem.getInt(i));
            rv.put(Reminders.METHOD, Reminders.METHOD_ALERT);
            cr.insert(calAdapter(Reminders.CONTENT_URI, account), rv);
        }
        JSONObject o = EnzServices.ok();
        o.put("id", id);
        return o;
    }
}
