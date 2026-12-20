// PipeWire SPA builders and loop operations are C macros. Keep ownership of
// Rust frames and sample queues on the other side of this small adapter.
#include <pipewire/pipewire.h>
#include <spa/param/video/format-utils.h>
#include <spa/param/audio/format-utils.h>
#include <unistd.h>

struct source {
    struct pw_main_loop *loop;
    struct pw_context *context;
    struct pw_core *core;
    struct pw_stream *stream;
    struct spa_hook hook;
    struct spa_video_info_raw format;
    void *user;
    int mode; // 0: desktop, 1: sink monitor, 2: playback
    int virtual_display;
    int failed;
};

extern int lv_pixels(void *, const uint8_t *, uint32_t, uint32_t, uint32_t, int, int);
extern void lv_audio(void *, float *, size_t, int);

static void format_changed(void *arg, uint32_t id, const struct spa_pod *param) {
    struct source *s = arg;
    if (s->mode || id != SPA_PARAM_Format || !param) return;
    if (spa_format_video_raw_parse(param, &s->format) < 0) s->failed = 1;
}

static void process(void *arg) {
    struct source *s = arg;
    struct pw_buffer *b = pw_stream_dequeue_buffer(s->stream);
    if (!b) return;
    if (!b->buffer->n_datas) goto done;
    struct spa_data *d = &b->buffer->datas[0];
    struct spa_chunk *c = d->chunk;
    if (!d->data || !c) goto done;
    if (s->mode == 2) {
        size_t frames = d->maxsize / 8;
        if (b->requested && b->requested < frames) frames = b->requested;
        lv_audio(s->user, d->data, frames * 2, 1);
        c->offset = 0;
        c->stride = 8;
        c->size = frames * 8;
        b->size = frames;
    } else if (c->size && c->offset <= d->maxsize && c->size <= d->maxsize - c->offset) {
        uint8_t *ptr = (uint8_t *)d->data + c->offset;
        if (s->mode == 1) {
            if (c->offset % 4 == 0) lv_audio(s->user, (float *)ptr, c->size / 8 * 2, 0);
        } else {
            uint32_t w = s->format.size.width, h = s->format.size.height;
            uint32_t stride = c->stride > 0 ? (uint32_t)c->stride : w * 4;
            if (w && h && w <= 16384 && h <= 16384 && stride >= w * 4 &&
                (uint64_t)(h - 1) * stride + w * 4 <= c->size) {
                int rgb = s->format.format == SPA_VIDEO_FORMAT_RGBx ||
                          s->format.format == SPA_VIDEO_FORMAT_RGBA;
                if (lv_pixels(s->user, ptr, w, h, stride, rgb, s->virtual_display) < 0)
                    s->failed = 2;
            }
        }
    }
done:
    pw_stream_queue_buffer(s->stream, b);
}

static const struct pw_stream_events events = {
    PW_VERSION_STREAM_EVENTS, .param_changed = format_changed, .process = process
};

void lv_free(struct source *s) {
    if (s->stream) pw_stream_destroy(s->stream);
    if (s->core) pw_core_disconnect(s->core);
    if (s->context) pw_context_destroy(s->context);
    if (s->loop) pw_main_loop_destroy(s->loop);
    free(s);
}

void lv_init(void) { pw_init(NULL, NULL); }

// Offer an exact mode first for resizable outputs. A compositor with a
// fixed-size output can still negotiate the second format.
static uint32_t video_formats(struct spa_pod_builder *builder, const struct spa_pod **params,
                              uint32_t w, uint32_t h) {
    uint32_t count = 0;
    struct spa_rectangle preferred = (w && h) ? SPA_RECTANGLE(w, h) : SPA_RECTANGLE(1920, 1080);
    if (w && h) {
        params[count++] = spa_pod_builder_add_object(builder, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
            SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
            SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
            SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx,
                SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA),
            SPA_FORMAT_VIDEO_size, SPA_POD_Rectangle(&preferred));
    }
    params[count++] = spa_pod_builder_add_object(builder, SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
        SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
        SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
        SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(5, SPA_VIDEO_FORMAT_BGRx,
            SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA),
        SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(
            &preferred, &SPA_RECTANGLE(2,2), &SPA_RECTANGLE(16384,16384)));
    return count;
}

int lv_resize(struct source *s, uint32_t w, uint32_t h) {
    if (!s->virtual_display || !w || !h) return -1;
    uint8_t bytes[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(bytes, sizeof(bytes));
    const struct spa_pod *params[2];
    uint32_t count = video_formats(&builder, params, w, h);
    return pw_stream_update_params(s->stream, params, count);
}

struct source *lv_new(int fd, uint32_t node, int mode, void *user, uint32_t w, uint32_t h) {
    struct source *s = calloc(1, sizeof(*s));
    if (!s) { if (fd >= 0) close(fd); return NULL; }
    s->mode = mode;
    s->user = user;
    s->loop = pw_main_loop_new(NULL);
    if (!s->loop) goto fail;
    struct pw_loop *loop = pw_main_loop_get_loop(s->loop);
    uint8_t bytes[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(bytes, sizeof(bytes));
    const struct spa_pod *params[2];
    uint32_t count = 1;
    if (!mode) {
        s->context = pw_context_new(loop, NULL, 0);
        if (!s->context) goto fail;
        s->core = pw_context_connect_fd(s->context, fd, NULL, 0);
        fd = -1;
        if (!s->core) goto fail;
        s->stream = pw_stream_new(s->core, "Local View", pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture", NULL));
        if (!s->stream) goto fail;
        pw_stream_add_listener(s->stream, &s->hook, &events, s);
        s->virtual_display = w && h;
        count = video_formats(&builder, params, w, h);
    } else {
        struct pw_properties *props = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CATEGORY, mode == 1 ? "Capture" : "Playback",
            PW_KEY_MEDIA_ROLE, "Movie", PW_KEY_NODE_LATENCY, "960/48000", NULL);
        if (mode == 1) pw_properties_set(props, PW_KEY_STREAM_CAPTURE_SINK, "true");
        s->stream = pw_stream_new_simple(loop, "Local View", props, &events, s);
        if (!s->stream) goto fail;
        params[0] = spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = 48000,
                .channels = 2, .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR }));
        node = PW_ID_ANY;
    }
    if (pw_stream_connect(s->stream, mode == 2 ? PW_DIRECTION_OUTPUT : PW_DIRECTION_INPUT,
            node, PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, params, count) < 0) goto fail;
    return s;
fail:
    if (fd >= 0) close(fd);
    lv_free(s);
    return NULL;
}

int lv_poll(struct source *s) {
    if (pw_loop_iterate(pw_main_loop_get_loop(s->loop), 0) < 0) return -1;
    if (s->failed == 2) return -2;
    return s->failed || pw_stream_get_state(s->stream, NULL) <= PW_STREAM_STATE_UNCONNECTED ? -1 : 0;
}
