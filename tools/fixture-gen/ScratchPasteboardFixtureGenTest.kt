package com.crosspaste.rustfixture

import androidx.compose.ui.graphics.toArgb
import com.crosspaste.app.AppInfo
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.config.DesktopAppConfig
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.notification.NotificationManager
import com.crosspaste.paste.DesktopReadTransferable
import com.crosspaste.paste.DesktopTransferableConsumer
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteReleaseService
import com.crosspaste.paste.PasteSourceContext
import com.crosspaste.paste.item.DefaultPasteItemReader
import com.crosspaste.paste.item.PasteCoordinate
import com.crosspaste.paste.item.PasteItem
import com.crosspaste.paste.plugin.process.DiscardOversizedNonFilePlugin
import com.crosspaste.paste.plugin.process.DistinctPlugin
import com.crosspaste.paste.plugin.process.FileToUrlPlugin
import com.crosspaste.paste.plugin.process.FilesToImagesPlugin
import com.crosspaste.paste.plugin.process.GenerateTextPlugin
import com.crosspaste.paste.plugin.process.GenerateUrlPlugin
import com.crosspaste.paste.plugin.process.PasteProcessPlugin
import com.crosspaste.paste.plugin.process.RemoveFolderImagePlugin
import com.crosspaste.paste.plugin.process.RemoveHtmlImagePlugin
import com.crosspaste.paste.plugin.process.RemoveInvalidPlugin
import com.crosspaste.paste.plugin.process.SortPlugin
import com.crosspaste.paste.plugin.process.TextToColorPlugin
import com.crosspaste.paste.plugin.type.DesktopColorTypePlugin
import com.crosspaste.paste.plugin.type.DesktopFilesTypePlugin
import com.crosspaste.paste.plugin.type.DesktopHtmlTypePlugin
import com.crosspaste.paste.plugin.type.DesktopImageTypePlugin
import com.crosspaste.paste.plugin.type.DesktopRtfTypePlugin
import com.crosspaste.paste.plugin.type.DesktopTextTypePlugin
import com.crosspaste.paste.plugin.type.DesktopUrlTypePlugin
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.utils.ColorParser
import com.crosspaste.utils.DesktopUrlUtils
import com.crosspaste.utils.HtmlColorUtils
import com.crosspaste.utils.getPlatformUtils
import com.crosspaste.utils.getRtfUtils
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.awt.Toolkit
import java.io.File
import java.util.Base64
import kotlin.test.Test

/**
 * Pasteboard fixtures: what the Kotlin desktop collects from a given native macOS pasteboard,
 * and the pure helpers that collection uses. See "Golden fixtures" in docs/REWRITE.md.
 *
 * The pasteboard cases write the system pasteboard through `pasteboard.js`, read it back with
 * AWT, and run the production type plugins and process plugins (the DAO and release service are
 * test doubles that capture the collected items). Back up the pasteboard before running and
 * restore it afterwards; quit CrossPaste first, or it records every case.
 */
class ScratchPasteboardFixtureGenTest {

    private val appInfo =
        AppInfo(appInstanceId = "fixture-app", appVersion = "1.0.0", appRevision = "Unknown", userName = "fixture")

    private val source = "FixtureApp"

    private fun b64(bytes: ByteArray) = Base64.getEncoder().encodeToString(bytes)

    private fun entry(
        type: String,
        bytes: ByteArray,
    ) = buildJsonObject {
        put("type", type)
        put("data", b64(bytes))
    }

    private fun utf8(
        type: String,
        text: String,
    ) = entry(type, text.encodeToByteArray())

    private fun text(value: String) = utf8("public.utf8-plain-text", value)

    private fun html(value: String) = utf8("public.html", value)

    private fun rtf(value: String) = utf8("public.rtf", value)

    private val rtfHello = "{\\rtf1\\ansi\\ansicpg1252\\cocoartf2822\n{\\fonttbl\\f0\\fswiss\\fcharset0 Helvetica;}\n" +
        "{\\colortbl;\\red255\\green255\\blue255;\\red255\\green0\\blue0;}\n\\f0\\fs24 \\cf2 Hello RTF}"

    private val rtfHighlight = "{\\rtf1\\ansi{\\fonttbl\\f0 Helvetica;}{\\colortbl;\\red255\\green255\\blue0;}" +
        "\\f0\\cb1\\highlight1 Marked}"

    /** Each case: a name and the pasteboard items, each a list of (type, data). */
    private fun pasteboardCases(): List<Pair<String, List<List<JsonObject>>>> =
        listOf(
            "text_ascii" to listOf(listOf(text("hello world"))),
            "text_unicode" to listOf(listOf(text("中文 😀 test\nline2"))),
            "text_whitespace" to listOf(listOf(text("   "))),
            "text_empty" to listOf(listOf(text(""))),
            "text_url" to listOf(listOf(text("https://crosspaste.com/en/download?x=1#top"))),
            "text_url_padded" to listOf(listOf(text("  https://example.com/path  "))),
            "text_url_no_scheme" to listOf(listOf(text("www.example.com"))),
            "text_file_url" to listOf(listOf(text("file:///Users/fixture/a.txt"))),
            "text_mailto" to listOf(listOf(text("mailto:someone@example.com"))),
            "text_color_hex" to listOf(listOf(text("#FF8800"))),
            "text_color_rgb" to listOf(listOf(text("rgb(12, 34, 56)"))),
            "text_color_name" to listOf(listOf(text("red"))),
            "text_utf16_only" to
                listOf(listOf(entry("public.utf16-plain-text", "utf16 文本".toByteArray(Charsets.UTF_16LE)))),
            "text_invalid_utf8" to
                listOf(listOf(entry("public.utf8-plain-text", byteArrayOf(0x61, 0xFF.toByte(), 0x62, 0xC3.toByte())))),
            "two_items" to listOf(listOf(text("first")), listOf(text("second"))),
            "html_and_text" to
                listOf(listOf(html("<meta charset='utf-8'><b>Bold</b> text"), text("Bold text"))),
            "html_only" to listOf(listOf(html("<p>Hello <i>world</i></p>"))),
            "html_background" to
                listOf(listOf(html("<div style=\"background-color: #123456\">x</div>"), text("x"))),
            "html_body_bgcolor" to listOf(listOf(html("<body bgcolor=\"teal\"><p>y</p></body>"))),
            "html_ms_format" to
                listOf(
                    listOf(
                        html(
                            "Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:0000000199\r\n" +
                                "<html><body><!--StartFragment--><b>ms</b><!--EndFragment--></body></html>",
                        ),
                    ),
                ),
            "html_empty_text" to listOf(listOf(html("<img src=\"https://example.com/a.png\">"))),
            "rtf_and_text" to listOf(listOf(rtf(rtfHello), text("Hello RTF"))),
            "rtf_only" to listOf(listOf(rtf(rtfHello))),
            "rtf_highlight" to listOf(listOf(rtf(rtfHighlight), text("Marked"))),
            "rtf_html_text" to
                listOf(listOf(rtf(rtfHello), html("<p>Hello <b>RTF</b></p>"), text("Hello RTF"))),
            "url_safari" to
                listOf(
                    listOf(
                        utf8("public.url", "https://www.apple.com/"),
                        utf8("public.url-name", "Apple"),
                        text("https://www.apple.com/"),
                    ),
                ),
            "url_only" to listOf(listOf(utf8("public.url", "https://example.com/only"))),
            "url_with_title_text" to
                listOf(listOf(utf8("public.url", "https://example.com/t"), text("Example title"))),
            "unknown_type_only" to listOf(listOf(utf8("com.example.private", "secret"))),
            "text_and_unknown" to listOf(listOf(utf8("com.example.private", "secret"), text("visible"))),
            "text_crlf" to listOf(listOf(text("a\r\nb\nc\rd"))),
            "text_bom" to
                listOf(listOf(entry("public.utf8-plain-text", byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + "bom".encodeToByteArray()))),
            "text_nul" to listOf(listOf(text("a\u0000b"))),
            "text_invalid_sequences" to
                listOf(
                    listOf(
                        entry(
                            "public.utf8-plain-text",
                            byteArrayOf(
                                0x41, 0xE0.toByte(), 0x80.toByte(), 0x80.toByte(), 0x42, 0xF0.toByte(), 0x9F.toByte(),
                                0x98.toByte(), 0x43, 0xED.toByte(), 0xA0.toByte(), 0x80.toByte(), 0x44, 0xC0.toByte(),
                                0xAF.toByte(), 0x45, 0xF4.toByte(), 0x90.toByte(), 0x80.toByte(), 0x80.toByte(), 0x46,
                                0xE2.toByte(), 0x82.toByte(),
                            ),
                        ),
                    ),
                ),
            "html_crlf" to listOf(listOf(html("<p>a</p>\r\n<p>b</p>\r"))),
            "html_nul" to listOf(listOf(html("<p>x</p>\u0000<p>junk</p>"))),
            "html_bom" to
                listOf(listOf(entry("public.html", byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + "<p>bom</p>".encodeToByteArray()))),
            "html_two_items" to listOf(listOf(html("<p>one</p>")), listOf(html("<p>two</p>"))),
            "text_then_html_items" to listOf(listOf(text("plain item")), listOf(html("<p>html item</p>"))),
            "rtf_stray_brace" to listOf(listOf(rtf("{\\rtf1 a}}"), text("a"))),
            "rtf_non_ascii" to listOf(listOf(rtf("{\\rtf1 caf\u00e9 \u4e2d}"))),
            "url_space" to listOf(listOf(utf8("public.url", "https://example.com/a b"))),
            "url_invalid" to listOf(listOf(utf8("public.url", "not a url"), text("not a url"))),
            "url_uppercase" to listOf(listOf(utf8("public.url", "HTTPS://EXAMPLE.COM/Path"))),
            "url_file" to listOf(listOf(utf8("public.url", "file:///tmp/x y.txt"))),
            "url_mailto" to listOf(listOf(utf8("public.url", "mailto:a@example.com"))),
        )

    private fun configManager(): CommonConfigManager {
        val config = DesktopAppConfig(language = "en")
        val manager = mockk<CommonConfigManager>(relaxed = true)
        every { manager.getCurrentConfig() } returns config
        return manager
    }

    private fun processPlugins(
        configManager: CommonConfigManager,
        userDataPathProvider: UserDataPathProvider,
    ): List<PasteProcessPlugin> =
        listOf(
            RemoveInvalidPlugin,
            DiscardOversizedNonFilePlugin(configManager, mockk<NotificationManager>(relaxed = true)),
            DistinctPlugin(userDataPathProvider),
            GenerateTextPlugin(DefaultPasteItemReader()),
            GenerateUrlPlugin,
            TextToColorPlugin,
            FilesToImagesPlugin(userDataPathProvider),
            FileToUrlPlugin(userDataPathProvider),
            RemoveFolderImagePlugin(userDataPathProvider),
            RemoveHtmlImagePlugin(userDataPathProvider),
            SortPlugin,
        )

    private fun itemJson(item: PasteItem): JsonElement = Json.parseToJsonElement(item.toStoredJson())

    private fun setPasteboard(
        helper: String,
        items: List<List<JsonObject>>,
    ) {
        val file = File.createTempFile("pasteboard-case", ".json")
        file.writeText(
            buildJsonObject {
                put("items", buildJsonArray { items.forEach { add(JsonArray(it)) } })
            }.toString(),
        )
        val process = ProcessBuilder("osascript", "-l", "JavaScript", helper, "set", file.absolutePath)
            .redirectErrorStream(true)
            .start()
        val output = process.inputStream.readBytes().decodeToString()
        check(process.waitFor() == 0) { "pasteboard.js set failed: $output" }
        file.delete()
    }

    private fun collect(
        helper: String,
        items: List<List<JsonObject>>,
    ): JsonObject {
        setPasteboard(helper, items)
        Thread.sleep(100)
        val contents = Toolkit.getDefaultToolkit().systemClipboard.getContents(null)
        val configManager = configManager()
        val userDataPathProvider = mockk<UserDataPathProvider>(relaxed = true)
        val platform = getPlatformUtils().platform
        val pasteDao = mockk<PasteDao>(relaxed = true)
        coEvery { pasteDao.createPasteData(any()) } returns 1L
        val releaseService = mockk<PasteReleaseService>(relaxed = true)
        var collected: List<PasteItem>? = null
        coEvery { releaseService.releaseLocalPasteData(any(), any(), any()) } answers {
            collected = secondArg()
        }
        val consumer =
            DesktopTransferableConsumer(
                appInfo,
                pasteDao,
                releaseService,
                listOf(
                    DesktopColorTypePlugin(),
                    DesktopFilesTypePlugin(appInfo, configManager, platform, userDataPathProvider),
                    DesktopHtmlTypePlugin(platform),
                    DesktopRtfTypePlugin(),
                    DesktopImageTypePlugin(appInfo, mockk(relaxed = true), platform, userDataPathProvider),
                    DesktopTextTypePlugin(),
                    DesktopUrlTypePlugin(platform),
                ),
            )
        runBlocking {
            consumer.consume(DesktopReadTransferable(contents!!), PasteSourceContext(source = source, remote = false))
                .getOrThrow()
        }

        return buildJsonObject {
            val items = collected
            if (items == null) {
                put("collected", JsonNull)
                put("released", JsonNull)
                return@buildJsonObject
            }
            put("collected", buildJsonArray { items.forEach { add(itemJson(it)) } })
            var processed: List<PasteItem> = items
            val coordinate = PasteCoordinate(id = 1L, appInstanceId = appInfo.appInstanceId)
            for (plugin in processPlugins(configManager, userDataPathProvider)) {
                processed = runCatching { plugin.process(coordinate, processed, source) }.getOrElse { processed }
            }
            if (processed.isEmpty()) {
                put("released", JsonNull)
                return@buildJsonObject
            }
            val first = processed.first()
            put(
                "released",
                buildJsonObject {
                    put("pasteAppearItem", first.toStoredJson())
                    put("pasteCollection", PasteCollection(processed.drop(1)).toStoredJson())
                    put("pasteType", first.getPasteType().type)
                    put("size", processed.sumOf { it.size })
                    put("hash", first.hash)
                },
            )
        }
    }

    private val colorInputs =
        listOf(
            "#FF8800", "#f80", "#F808", "#11223344", "#12345", "#GG0000", "FF8800", "red", "Red", "transparent",
            "rebeccapurple", "rgb(12, 34, 56)", "rgb(300,-5,12.6)", "rgb(10%,50%,100%)", "rgb( 1 , 2 , 3 )",
            "rgba(1,2,3,0.5)", "rgba(1,2,3,1.5)", "rgba(255,255,255,.25)", "hsl(120, 100%, 50%)",
            "hsl(-30, 50%, 25%)", "hsl(400, 10%, 90%)", "hsla(240, 100%, 50%, 0.3)", "hsl(0,0%,50%)",
            "rgb(1,2)", " #FF0000", "#FF0000 ", "", "  ", "inherit", "rgb(1,2,3", "RGB(1,2,3)", "hsl(1,2,3)",
            "rgb(+5,-0,.5)", "rgba(0,0,0,0)", "#000", "#ffffff", "lightgoldenrodyellow", "grey", "gray",
            "add", "cafe", "bad", " red ", "#+12345", "#-1ffff", "Rgb(1,2,3)", "rgb(1,2,3) ", "hsla(1,2%,3%,.5)",
            "#\uFF26\uFF260000", "#\u0660\u0661\u0662\u0663\u0664\u0665", "hsl(0, 0, 0)", "hsl(1,05,3%)",
            "rgb(.,1,2)", "rgba(1,2,3,)", "hsl(50%, 100%, 50%)", "rgb(1e2,2,3)", "rgb(1,2,3)x",
            "#FF8800FF", "#ff8800aa", "#80FF8800", "#F80F", "hsla(-30, 50%, 25%, 0.5)", "hsla(-400, 50%, 25%, 80%)",
            "hsla(50%, 100%, 50%, 0.5)", "hsl(-50%, 100%, 50%)",
        )

    private val urlInputs =
        listOf(
            "https://crosspaste.com/en/download?x=1#top", "http://example.com", "https://example.com/a b",
            "https://例子.测试/路径", "ftp://example.com/file", "file:///Users/fixture/a.txt", "file:/tmp/x",
            "mailto:someone@example.com", "jar:file:/a.jar!/b", "javascript:alert(1)", "data:text/plain,hi",
            "www.example.com", "example.com", "https://", "http://[::1]:8080/", "http://user:pw@host:99/p?q#f",
            "https://example.com/%zz", "https://example.com/%20", "custom-scheme://x", "tel:+123", "news:comp",
            "HTTPS://EXAMPLE.COM", "http://exa mple.com", "http://example.com:99999", "http://example.com:-1",
            "", "   ", "https://example.com/é", "https://example.com/|pipe", "urn:isbn:0451450523",
            "http:example.com", "http:/example.com", "http://", "/relative/path", "#fragment",
            "http://[::1%en0]/", "http://[fe80::1%25en0]/", "http://[::ffff:1.2.3.4]/", "http://[1:2:3:4:5:6:7:8:9]/",
            "http://1.2.3.4.5/", "http://256.1.1.1/", "http://a_b.example.com/", "http://-a.example.com/",
            "http://a-.example.com/", "http://1a.example.com/", "http://a@b@c/", "http://host:+80/",
            "http://host:\u0668\u0660/", "http://host:2147483648/", "http://ex%41mple.com/", "HTTP://\u4f8b\u5b50.cn",
            "url:http://example.com/u", "URL:https://example.com", "jar:http://x/a.jar!/b#r", "jar:http://x/a.jar",
            "  jar:#x", "jar:jar:http://x!/a!/b", "file:C:\\x", "mailto:", "mailto:  ", "mailto:a@b#frag",
            "mailto:a@b?subject=hi", "http://user name@host/", "http://host/p?q=1#f#g", "http://host#", "http://host?",
            "http:?q", "http://h/a\tb", "  http://example.com/  ", "http://example.com/\u0000",
            "https://example.com/\uD83D\uDE00", "ftp://user:@host/", "http://[::1]x/", "jrt:/java.base/x",
            "http://host:/", "http://:80/", "http://%41/", "https://a.b.c.d.e.f.g/", "https://xn--fsq.com/",
            "url:jar:http://x/a.jar!/b", "url:jar:file:/a.jar!/", "URL:jar:http://x/a.jar", "url:jar:#x",
            "url:jar:jar:http://x!/a!/b", "url:mailto:a@b", "url:mailto:", "url:file:/x[y]",
            "https://example.com/{id}", "https://example.com/a<b>", "https://example.com/a\"b",
            "https://example.com/a^b", "https://example.com/a`b", "http:\\\\example.com\\a",
            "https://example.com\\path", "https://example.com/a[b]", "https://example.com/?q=[1]",
            "https://example.com/#a{b}", "https://example.com/?q={x}", "https://example.com/?q=a|b",
            "https://example.com/#a\"b", "https://u{s}@example.com/", "https://exa{m}ple.com/",
            "http://example.com/%", "http://example.com/%2", "http://example.com/?q=%",
            "http://example.com/#%zz", "http://example.com/%E4%BD%A0", "https://user@@example.com/",
            "https://exa%20mple.com/", "http://0x7f.1/", "http://127.1/", "https://EXAMPLE.com:443/",
            "https://example.com:/", "file:/C:/x", "file://server/share", "mailto:a@b,c@d", "https://xn--/",
            "https://a..b/", "https://-a-.com/", "ftp://a:b@c:21/d;type=i", "https://example.com/a%2Fb",
            "https://例子.测试/a{b}", "jar:file:/a.jar!/b{c}", "HTTP://example.com", "https:example.com",
            "http:/example.com/a", "https://example.com/a#b#c", "https://example.com/a?b#c?d",
            "https://example.com/\u00A0", "https://example.com/\u2028", "https://example.com/\u0085",
        )

    private val htmlBackgroundInputs =
        listOf(
            "<div style=\"background-color: #123456\">x</div>",
            "<body bgcolor=\"teal\"><p>y</p></body>",
            "<body style=\"background: linear-gradient(red, blue)\">z</body>",
            "<div>a</div><div style=\"background:#fff\">b</div>",
            "<main style=\"background-color: rgb(1,2,3)\">m</main><p>other</p>",
            "<div class=\"container\" style=\"background-color: hsl(120,100%,50%) !important\">c</div><p>p</p>",
            "<p>plain</p>",
            "<html style=\"background-color: #abc\"><body><p>h</p><p>i</p></body></html>",
            "<div style=\"background: url(x.png) #00ff00\">u</div>",
            "<div style=\"background-color: transparent\">t</div>",
            "<div style=\"/* c */ background-color: red; background-color: blue\">d</div>",
            "<table bgcolor=\"#FF0000\"><tr><td>t</td></tr></table>",
            "<div style=\"background: url('a;b.png') #00ff00\">q</div>",
            "<div style='background: url(\"x;y.png\"), linear-gradient(red, blue); background-color: #010203'>g</div>",
            "<div style=\"background-image: url(a.png); background-color: rgb(1, 2, 3)\">s</div>",
            "<p style=\"background-color:#abc\">x<main style=\"background-color:#ff0000\">y</main>",
            "<p style=\"background-color:#abc\">x<dialog style=\"background-color:#ff0000\">y</dialog>",
            "",
        )

    private val rtfInputs =
        listOf(
            rtfHello,
            rtfHighlight,
            "{\\rtf1 plain}",
            "{\\rtf1\\ansi{\\colortbl;\\red0\\green0\\blue255;}\\cb1 blue background}",
            "not rtf at all",
            "{\\rtf1 a}}",
            "{\\rtf1 caf\u00e9 \u4e2d}",
            "}",
            "{\\rtf1 {\\b bold} and {\\i italic}\\par next}",
            "",
        )

    @Test
    fun generatePasteboard() {
        val out = System.getenv("CROSSPASTE_PASTEBOARD_FIXTURE_OUT") ?: return
        val helper = System.getenv("CROSSPASTE_PASTEBOARD_HELPER") ?: error("Set CROSSPASTE_PASTEBOARD_HELPER")
        val rtfUtils = getRtfUtils()
        val root =
            buildJsonObject {
                put(
                    "pasteboards",
                    buildJsonArray {
                        pasteboardCases().forEach { (name, items) ->
                            add(
                                buildJsonObject {
                                    put("name", name)
                                    put("items", buildJsonArray { items.forEach { add(JsonArray(it)) } })
                                    collect(helper, items).forEach { (key, value) -> put(key, value) }
                                },
                            )
                        }
                    },
                )
                put(
                    "colors",
                    buildJsonArray {
                        colorInputs.forEach { input ->
                            add(
                                buildJsonObject {
                                    put("input", input)
                                    put("toColor", ColorParser.toColor(input)?.toArgb())
                                    put("parseHexColor", ColorParser.parseHexColor(input)?.toArgb())
                                },
                            )
                        }
                    },
                )
                put(
                    "urls",
                    buildJsonArray {
                        urlInputs.forEach { input ->
                            add(
                                buildJsonObject {
                                    put("input", input)
                                    put("valid", DesktopUrlUtils.isValidUrl(input))
                                },
                            )
                        }
                    },
                )
                put(
                    "htmlBackgrounds",
                    buildJsonArray {
                        htmlBackgroundInputs.forEach { input ->
                            add(
                                buildJsonObject {
                                    put("input", input)
                                    put("background", HtmlColorUtils.getBackgroundColor(input)?.toArgb())
                                },
                            )
                        }
                    },
                )
                put(
                    "rtfHtml",
                    buildJsonArray {
                        rtfInputs.forEach { input ->
                            val html = rtfUtils.rtfToHtml(input)
                            add(
                                buildJsonObject {
                                    put("input", input)
                                    put("html", html)
                                    put("text", rtfUtils.getText(input))
                                    put("background", html?.let { HtmlColorUtils.getBackgroundColor(it)?.toArgb() })
                                },
                            )
                        }
                    },
                )
            }
        File(out).writeText(Json { prettyPrint = true }.encodeToString(JsonObject.serializer(), root) + "\n")
    }
}
