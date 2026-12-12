package com.limelight.piulink;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.SystemClock;
import android.util.AttributeSet;
import android.view.LayoutInflater;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;
import com.limelight.R;
import com.limelight.utils.TouchDialog;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import okio.ByteString;
import java.util.Collections;
import java.util.HashSet;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.TimeUnit;
import okhttp3.Call;
import okhttp3.Callback;
import okhttp3.OkHttpClient;
import okhttp3.Request;
import okhttp3.Response;
import okhttp3.ResponseBody;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

public final class Announcements extends LinearLayout {
    private static final int BYTE_LIMIT = 16_384;
    private static final String DISMISSED = "dismissed_items";
    private static final OkHttpClient HTTP = new OkHttpClient.Builder()
            .followRedirects(false).followSslRedirects(false).callTimeout(5, TimeUnit.SECONDS).build();
    private static final Request FEED = new Request.Builder()
            .url("https://atipiu.github.io/PiuLink-Community/announcements.json")
            .header("Cache-Control", "no-cache").build();
    private final SharedPreferences preferences;
    private long lastAttempt = -60_000;

    public Announcements(Context context, AttributeSet attrs) {
        super(context, attrs);
        preferences = context.getSharedPreferences("official_announcements", Context.MODE_PRIVATE);
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        refresh();
    }

    private Locale currentLocale() {
        return com.limelight.utils.UiHelper.currentLocale(getContext());
    }

    public void refresh() {
        long now = SystemClock.elapsedRealtime();
        if (!isAttachedToWindow() || now - lastAttempt < 60_000) return;
        lastAttempt = now;
        final Locale locale = currentLocale();
        HTTP.newCall(FEED).enqueue(new Callback() {
            @Override public void onFailure(Call call, IOException error) { }

            @Override public void onResponse(Call call, Response response) {
                try (Response closed = response) {
                    ResponseBody body = closed.body();
                    if (!closed.isSuccessful() || body == null || body.source().request(BYTE_LIMIT + 1)) return;
                    List<Item> items = readItems(new JSONObject(body.source().readUtf8()), locale);
                    if (items != null) post(() -> { if (isAttachedToWindow()) showItems(items); });
                } catch (IOException | JSONException ignored) {
                }
            }
        });
    }

    static List<Item> readItems(JSONObject root, Locale locale) {
        JSONArray entries = root.optJSONArray("items");
        if (!(root.opt("version") instanceof Number) || root.optInt("version") != 1 || entries == null) return null;
        Locale effective = locale == null ? Locale.getDefault() : locale;
        List<Item> items = new ArrayList<>();
        for (int index = 0; index < Math.min(entries.length(), 3); index++) {
            JSONObject entry = entries.optJSONObject(index);
            if (entry == null) continue;
            Item item = resolveItem(entry, effective);
            if (item != null) items.add(item);
        }
        return items;
    }

    private static Item resolveItem(JSONObject entry, Locale locale) {
        JSONObject localizedMap = entry.optJSONObject("locales");
        JSONObject localized = findLocalizedObject(localizedMap, locale);
        if (localized == null && !supportsHanScript(locale) && localizedMap != null) {
            localized = findByKeyIgnoreCase(localizedMap, "en");
        }
        if (localized != null && localized.opt("title") instanceof String && localized.opt("body") instanceof String) {
            return validItem(localized.optString("title"), localized.optString("body"));
        }

        String itemLang = entry.optString("lang", "").trim();
        if (!itemLang.isEmpty() && !matchesLocaleTag(itemLang, locale)) return null;

        if (!(entry.opt("title") instanceof String) || !(entry.opt("body") instanceof String)) return null;
        String title = entry.optString("title");
        String body = entry.optString("body");
        if (itemLang.isEmpty() && !supportsHanScript(locale) && (containsHan(title) || containsHan(body))) {
            return null;
        }
        return validItem(title, body);
    }

    private static Item validItem(String title, String body) {
        if (title.trim().isEmpty() || body.trim().isEmpty() || title.length() > 100 || body.length() > 600) return null;
        return new Item(title, body);
    }

    private static JSONObject findLocalizedObject(JSONObject map, Locale locale) {
        if (map == null || locale == null) return null;
        String[] candidates = new String[]{
                locale.toLanguageTag(),
                locale.getCountry().isEmpty() ? "" : locale.getLanguage() + "-" + locale.getCountry(),
                locale.getLanguage()
        };
        for (String candidate : candidates) {
            JSONObject matched = findByKeyIgnoreCase(map, candidate);
            if (matched != null) return matched;
        }
        return null;
    }

    private static JSONObject findByKeyIgnoreCase(JSONObject map, String candidate) {
        if (map == null || candidate == null || candidate.isEmpty()) return null;
        String normalized = candidate.replace('_', '-');
        Iterator<String> keys = map.keys();
        while (keys.hasNext()) {
            String key = keys.next();
            if (key.replace('_', '-').equalsIgnoreCase(normalized)) {
                return map.optJSONObject(key);
            }
        }
        return null;
    }

    private static boolean matchesLocaleTag(String tag, Locale locale) {
        String normalized = tag.replace('_', '-');
        return normalized.equalsIgnoreCase(locale.getLanguage())
                || normalized.equalsIgnoreCase(locale.toLanguageTag())
                || (!locale.getCountry().isEmpty()
                    && normalized.equalsIgnoreCase(locale.getLanguage() + "-" + locale.getCountry()));
    }

    private static boolean supportsHanScript(Locale locale) {
        String language = locale == null ? "" : locale.getLanguage();
        return "zh".equalsIgnoreCase(language) || "ja".equalsIgnoreCase(language) || "ko".equalsIgnoreCase(language);
    }

    private static final java.util.regex.Pattern HAN_SCRIPT = java.util.regex.Pattern.compile("\\p{sc=Han}");

    private static boolean containsHan(String text) {
        return HAN_SCRIPT.matcher(text).find();
    }

    private void showItems(List<Item> items) {
        Set<String> dismissed = preferences.getStringSet(DISMISSED, Collections.emptySet());
        List<Item> visible = new ArrayList<>(items.size());
        for (Item item : items) {
            if (!dismissed.contains(item.key)) visible.add(item);
        }

        LinearLayout rows = findViewById(R.id.announcementItems);
        rows.removeAllViews();
        if (visible.isEmpty()) {
            setVisibility(View.GONE);
            return;
        }
        findViewById(R.id.announcementDismiss).setOnClickListener(view -> {
            Set<String> updated = new HashSet<>(preferences.getStringSet(DISMISSED, Collections.emptySet()));
            for (Item item : visible) updated.add(item.key);
            preferences.edit().putStringSet(DISMISSED, updated).apply();
            setVisibility(View.GONE);
        });

        LayoutInflater inflater = LayoutInflater.from(getContext());
        for (Item item : visible) {
            View row = inflater.inflate(R.layout.view_announcement_item, rows, false);
            row.<TextView>findViewById(R.id.announcementTitle).setText(item.title);
            row.<TextView>findViewById(R.id.announcementPreview).setText(item.body);
            row.setOnClickListener(view -> new TouchDialog(getContext()).setTitle(item.title).setMessage(item.body)
                    .setPositiveButton(android.R.string.ok, null).show());
            rows.addView(row);
        }
        setVisibility(View.VISIBLE);
    }

    static final class Item {
        final String title;
        final String body;
        final String key;

        Item(String title, String body) {
            this.title = title;
            this.body = body;
            try {
                // The feed has no item IDs. An edited announcement should be visible again.
                String content = title.length() + ":" + title + body;
                byte[] digest = MessageDigest.getInstance("SHA-256").digest(content.getBytes(StandardCharsets.UTF_8));
                key = ByteString.of(digest).base64();
            } catch (NoSuchAlgorithmException unavailable) {
                throw new AssertionError(unavailable);
            }
        }
    }
}
