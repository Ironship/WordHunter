#include "mnn_wrapper.h"

#include <MNN/ErrorCode.hpp>
#include <MNN/Interpreter.hpp>
#include <MNN/MNNForwardType.h>
#include <MNN/Tensor.hpp>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <limits>
#include <memory>
#include <vector>

struct MnnEngine {
    MNN::Interpreter* interpreter = nullptr;
    MNN::Session* session = nullptr;
    MNN::BackendConfig backend_config;
    std::vector<int> last_in_dims;
    bool session_resized = false;

    MnnEngine() = default;
    MnnEngine(const MnnEngine&) = delete;
    MnnEngine& operator=(const MnnEngine&) = delete;

    ~MnnEngine() {
        if (interpreter) {
            if (session) {
                try {
                    interpreter->releaseSession(session);
                } catch (...) {
                }
                session = nullptr;
            }
            try {
                MNN::Interpreter::destroy(interpreter);
            } catch (...) {
            }
            interpreter = nullptr;
        }
    }
};

namespace {

void set_error(char* err_buf, size_t err_cap, const char* msg) {
    if (!err_buf || err_cap == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    std::snprintf(err_buf, err_cap, "%s", msg);
    err_buf[err_cap - 1] = '\0';
}

}  // namespace

extern "C" {

MnnEngine* mnn_engine_create(const char* model_path,
                             int threads,
                             int precision_low,
                             int memory_low,
                             char* err_buf,
                             size_t err_cap) {
    set_error(err_buf, err_cap, "");
    if (!model_path || model_path[0] == '\0') {
        set_error(err_buf, err_cap, "mnn_engine_create: empty model_path");
        return nullptr;
    }

    try {
        std::unique_ptr<MnnEngine> engine(new MnnEngine());
        engine->interpreter = MNN::Interpreter::createFromFile(model_path);
        if (!engine->interpreter) {
            set_error(err_buf, err_cap,
                      "mnn_engine_create: MNN::Interpreter::createFromFile failed");
            return nullptr;
        }

        engine->interpreter->setSessionMode(MNN::Interpreter::Session_Release);
        engine->interpreter->setSessionMode(MNN::Interpreter::Session_Resize_Defer);

        engine->backend_config.precision =
            precision_low ? MNN::BackendConfig::Precision_Low
                          : MNN::BackendConfig::Precision_Normal;
        engine->backend_config.memory =
            memory_low ? MNN::BackendConfig::Memory_Low
                       : MNN::BackendConfig::Memory_Normal;
        engine->backend_config.power = MNN::BackendConfig::Power_Normal;

        MNN::ScheduleConfig config;
        config.type = MNN_FORWARD_CPU;
        config.backupType = MNN_FORWARD_CPU;
        config.numThread = threads > 0 ? threads : 1;
        config.backendConfig = &engine->backend_config;

        engine->session = engine->interpreter->createSession(config);
        if (!engine->session) {
            set_error(err_buf, err_cap,
                      "mnn_engine_create: MNN::Interpreter::createSession failed");
            return nullptr;
        }

        return engine.release();
    } catch (const std::exception& e) {
        set_error(err_buf, err_cap, e.what());
        return nullptr;
    } catch (...) {
        set_error(err_buf, err_cap, "mnn_engine_create: unknown C++ exception");
        return nullptr;
    }
}

int mnn_engine_run_nchw(MnnEngine* engine,
                        const float* input_data,
                        const int* in_dims,
                        int in_ndims,
                        float** out_data,
                        size_t* out_len,
                        int* out_dims,
                        int* out_ndims,
                        char* err_buf,
                        size_t err_cap) {
    set_error(err_buf, err_cap, "");
    if (!engine || !engine->interpreter || !engine->session) {
        set_error(err_buf, err_cap, "mnn_engine_run_nchw: null engine");
        return -1;
    }
    if (!in_dims || in_ndims <= 0 || in_ndims > 6) {
        set_error(err_buf, err_cap, "mnn_engine_run_nchw: invalid input ndims (expected 1..=6)");
        return -1;
    }
    if (!out_data || !out_len || !out_dims || !out_ndims) {
        set_error(err_buf, err_cap, "mnn_engine_run_nchw: null output pointer");
        return -1;
    }

    *out_data = nullptr;
    *out_len = 0;

    const int max_out_ndims = *out_ndims;
    if (max_out_ndims <= 0) {
        set_error(err_buf, err_cap, "mnn_engine_run_nchw: invalid out_dims capacity");
        return -1;
    }

    try {
        std::vector<int> dims(static_cast<size_t>(in_ndims));
        size_t in_total = 1;
        for (int i = 0; i < in_ndims; ++i) {
            if (in_dims[i] <= 0) {
                set_error(err_buf, err_cap,
                          "mnn_engine_run_nchw: input dimensions must be positive");
                return -1;
            }
            dims[static_cast<size_t>(i)] = in_dims[i];
            const size_t d = static_cast<size_t>(in_dims[i]);
            if (in_total > std::numeric_limits<size_t>::max() / d) {
                set_error(err_buf, err_cap, "mnn_engine_run_nchw: input size overflow");
                return -1;
            }
            in_total *= d;
        }
        if (in_total > 0 && !input_data) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: null input_data");
            return -1;
        }

        MNN::Tensor* input_tensor =
            engine->interpreter->getSessionInput(engine->session, nullptr);
        if (!input_tensor) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: getSessionInput returned null");
            return -1;
        }

        if (!engine->session_resized || engine->last_in_dims != dims) {
            engine->interpreter->resizeTensor(input_tensor, dims);
            engine->interpreter->resizeSession(engine->session);
            engine->last_in_dims = dims;
            engine->session_resized = true;
        }

        std::unique_ptr<MNN::Tensor, void (*)(MNN::Tensor*)> host_in(
            MNN::Tensor::create<float>(
                dims, const_cast<float*>(input_data), MNN::Tensor::CAFFE),
            MNN::Tensor::destroy);
        if (!host_in) {
            set_error(err_buf, err_cap,
                      "mnn_engine_run_nchw: failed to create host input tensor");
            return -1;
        }
        if (!input_tensor->copyFromHostTensor(host_in.get())) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: copyFromHostTensor failed");
            return -1;
        }

        const MNN::ErrorCode status = engine->interpreter->runSession(engine->session);
        if (status != MNN::NO_ERROR) {
            char msg[96];
            std::snprintf(msg, sizeof(msg),
                          "mnn_engine_run_nchw: runSession failed (code=%d)",
                          static_cast<int>(status));
            set_error(err_buf, err_cap, msg);
            return -1;
        }

        MNN::Tensor* output_tensor =
            engine->interpreter->getSessionOutput(engine->session, nullptr);
        if (!output_tensor) {
            set_error(err_buf, err_cap,
                      "mnn_engine_run_nchw: getSessionOutput returned null");
            return -1;
        }

        const std::vector<int> out_shape = output_tensor->shape();
        if (static_cast<int>(out_shape.size()) > max_out_ndims) {
            set_error(err_buf, err_cap,
                      "mnn_engine_run_nchw: output ndims exceeds caller buffer");
            return -1;
        }

        size_t total = 1;
        for (size_t i = 0; i < out_shape.size(); ++i) {
            if (out_shape[i] < 0) {
                set_error(err_buf, err_cap,
                          "mnn_engine_run_nchw: negative output dimension");
                return -1;
            }
            out_dims[i] = out_shape[i];
            const size_t d = static_cast<size_t>(out_shape[i]);
            if (d == 0) {
                total = 0;
            } else if (total > std::numeric_limits<size_t>::max() / d) {
                set_error(err_buf, err_cap, "mnn_engine_run_nchw: output size overflow");
                return -1;
            } else {
                total *= d;
            }
        }
        *out_ndims = static_cast<int>(out_shape.size());

        if (total == 0) {
            *out_data = nullptr;
            *out_len = 0;
            return 0;
        }

        if (total > std::numeric_limits<size_t>::max() / sizeof(float)) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: byte size overflow");
            return -1;
        }
        const size_t bytes = total * sizeof(float);
        std::unique_ptr<float, decltype(&std::free)> buf(
            static_cast<float*>(std::malloc(bytes)), &std::free);
        if (!buf) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: malloc failed");
            return -1;
        }

        std::unique_ptr<MNN::Tensor, void (*)(MNN::Tensor*)> host_out(
            MNN::Tensor::create<float>(out_shape, buf.get(), MNN::Tensor::CAFFE),
            MNN::Tensor::destroy);
        if (!host_out) {
            set_error(err_buf, err_cap,
                      "mnn_engine_run_nchw: failed to create host output tensor");
            return -1;
        }

        if (!output_tensor->copyToHostTensor(host_out.get())) {
            set_error(err_buf, err_cap, "mnn_engine_run_nchw: copyToHostTensor failed");
            return -1;
        }

        *out_data = buf.release();
        *out_len = total;
        return 0;
    } catch (const std::exception& e) {
        set_error(err_buf, err_cap, e.what());
        return -1;
    } catch (...) {
        set_error(err_buf, err_cap, "mnn_engine_run_nchw: unknown C++ exception");
        return -1;
    }
}

void mnn_engine_free_buf(float* buf) {
    std::free(buf);
}

void mnn_engine_destroy(MnnEngine* engine) {
    if (!engine) {
        return;
    }
    try {
        delete engine;
    } catch (...) {
    }
}

}  // extern "C"
