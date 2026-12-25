#include <cstddef>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <memory>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

#include "slimt/Frontend.hh"
#include "slimt/Io.hh"
#include "slimt/Model.hh"
#include "slimt/Response.hh"
#include "slimt/Types.hh"

#ifdef __ANDROID__
#include <android/log.h>
#define SLIMT_WRAPPER_LOG(...) \
    __android_log_print(ANDROID_LOG_ERROR, "slimt_wrapper", __VA_ARGS__)
#else
#define SLIMT_WRAPPER_LOG(...) std::fprintf(stderr, "[slimt_wrapper] " __VA_ARGS__)
#endif

namespace {

thread_local std::string g_last_error;

void record_error(const char* where, const char* what) {
    g_last_error.assign(where ? where : "slimt");
    g_last_error.append(": ");
    g_last_error.append(what ? what : "unknown error");
    SLIMT_WRAPPER_LOG("%s", g_last_error.c_str());
}

struct ServiceHandle {
    slimt::Async service;
    // `slimt::Async::id()` increments a non-atomic `size_t id_` during request
    // creation, so serialize request submission while keeping worker execution
    // and future waiting fully concurrent.
    std::mutex submit_mu;

    explicit ServiceHandle(const slimt::Config& cfg) : service(cfg) {}
};

// Walk the parameter index of a marian-format binary model and find the
// largest `encoder_lN_` / `decoder_lN_` indices present. Mirrors upstream
// `DavidVentura/slimt-sys` so tiny (6/2), base (6/6), and custom models load
// automatically without hardcoded architecture tables.
void detect_layer_counts(const std::string& model_path,
                         size_t& encoder_layers,
                         size_t& decoder_layers) {
    encoder_layers = 0;
    decoder_layers = 0;
    slimt::io::MmapFile mmap(model_path);
    auto items = slimt::io::load_items(mmap.data());
    for (const auto& item : items) {
        const std::string& name = item.name;
        constexpr size_t kMaxLayers = 64;
        auto check_prefix = [&](const char* prefix, size_t& out) {
            const size_t plen = std::strlen(prefix);
            if (name.compare(0, plen, prefix) != 0) {
                return;
            }
            size_t idx = 0;
            size_t pos = plen;
            while (pos < name.size() && name[pos] >= '0' && name[pos] <= '9') {
                idx = idx * 10 + static_cast<size_t>(name[pos] - '0');
                if (idx > kMaxLayers) {
                    return;
                }
                ++pos;
            }
            if (pos > plen && pos < name.size() && name[pos] == '_' && idx <= kMaxLayers &&
                idx > out) {
                out = idx;
            }
        };
        check_prefix("encoder_l", encoder_layers);
        check_prefix("decoder_l", decoder_layers);
    }
}

}  // namespace

extern "C" {

const char* slimt_last_error() {
    return g_last_error.c_str();
}

void* slimt_service_new(size_t workers, size_t cache_size) {
    try {
        g_last_error.clear();
        slimt::Config config;
        config.workers = workers == 0 ? 1 : workers;
        config.cache_size = cache_size;
        return new ServiceHandle(config);
    } catch (const std::exception& e) {
        record_error("slimt_service_new", e.what());
        return nullptr;
    } catch (...) {
        record_error("slimt_service_new", "unknown C++ exception");
        return nullptr;
    }
}

void slimt_service_delete(void* service_ptr) {
    if (!service_ptr) {
        return;
    }
    try {
        delete static_cast<ServiceHandle*>(service_ptr);
    } catch (const std::exception& e) {
        record_error("slimt_service_delete", e.what());
    } catch (...) {
        record_error("slimt_service_delete", "unknown C++ exception");
    }
}

void* slimt_model_load(const char* model_path,
                       const char* shortlist_path,
                       const char* src_vocab_path,
                       const char* trg_vocab_path) {
    try {
        g_last_error.clear();
        if (!model_path || model_path[0] == '\0') {
            record_error("slimt_model_load", "empty model_path");
            return nullptr;
        }
        if (!src_vocab_path || src_vocab_path[0] == '\0') {
            record_error("slimt_model_load", "empty src_vocab_path");
            return nullptr;
        }

        std::string src_vocab(src_vocab_path);
        std::string trg_vocab =
            (trg_vocab_path && trg_vocab_path[0] != '\0') ? std::string(trg_vocab_path)
                                                          : std::string();
        // Shared-vocab models pass identical src/trg paths; leave
        // `target_vocabulary` empty so slimt aliases the single Vocabulary.
        if (trg_vocab == src_vocab) {
            trg_vocab.clear();
        }

        slimt::Package<std::string> package{
            .model = std::string(model_path),
            .vocabulary = std::move(src_vocab),
            .target_vocabulary = std::move(trg_vocab),
            .shortlist = (shortlist_path && shortlist_path[0] != '\0')
                             ? std::string(shortlist_path)
                             : std::string(),
            .ssplit = std::string(),
        };

        size_t detected_enc = 0;
        size_t detected_dec = 0;
        detect_layer_counts(package.model, detected_enc, detected_dec);

        slimt::Model::Config config = slimt::preset::tiny();
        if (detected_enc > 0) {
            config.encoder_layers = detected_enc;
        }
        if (detected_dec > 0) {
            config.decoder_layers = detected_dec;
        }

        return new std::shared_ptr<slimt::Model>(
            std::make_shared<slimt::Model>(config, package));
    } catch (const std::exception& e) {
        record_error("slimt_model_load", e.what());
        return nullptr;
    } catch (...) {
        record_error("slimt_model_load", "unknown C++ exception");
        return nullptr;
    }
}

void slimt_model_delete(void* model_ptr) {
    if (!model_ptr) {
        return;
    }
    try {
        delete static_cast<std::shared_ptr<slimt::Model>*>(model_ptr);
    } catch (const std::exception& e) {
        record_error("slimt_model_delete", e.what());
    } catch (...) {
        record_error("slimt_model_delete", "unknown C++ exception");
    }
}

char* slimt_service_translate_one(void* service_ptr,
                                  void* model_ptr,
                                  const char* text,
                                  int html) {
    (void)html;
    try {
        g_last_error.clear();
        if (!service_ptr || !model_ptr) {
            record_error("slimt_service_translate_one", "null service or model pointer");
            return nullptr;
        }

        auto* handle = static_cast<ServiceHandle*>(service_ptr);
        const auto& model = *static_cast<std::shared_ptr<slimt::Model>*>(model_ptr);

        slimt::Options options;
        options.alignment = false;

        std::string source(text ? text : "");
        slimt::Handle future_handle = [&]() {
            std::lock_guard<std::mutex> lock(handle->submit_mu);
            return handle->service.translate(model, std::move(source), options);
        }();

        slimt::Response resp = future_handle.future().get();
        const std::string& target = resp.target.text;
        auto* out = static_cast<char*>(std::malloc(target.size() + 1));
        if (!out) {
            record_error("slimt_service_translate_one", "malloc failed");
            return nullptr;
        }
        std::memcpy(out, target.data(), target.size());
        out[target.size()] = '\0';
        return out;
    } catch (const std::exception& e) {
        record_error("slimt_service_translate_one", e.what());
        return nullptr;
    } catch (...) {
        record_error("slimt_service_translate_one", "unknown C++ exception");
        return nullptr;
    }
}

void slimt_string_free(char* s) {
    std::free(s);
}

}  // extern "C"
