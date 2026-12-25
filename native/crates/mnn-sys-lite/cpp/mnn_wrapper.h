#pragma once

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MnnEngine MnnEngine;

MnnEngine* mnn_engine_create(const char* model_path,
                             int threads,
                             int precision_low,
                             int memory_low,
                             char* err_buf,
                             size_t err_cap);

int mnn_engine_run_nchw(MnnEngine* engine,
                        const float* input_data,
                        const int* in_dims,
                        int in_ndims,
                        float** out_data,
                        size_t* out_len,
                        int* out_dims,
                        int* out_ndims,
                        char* err_buf,
                        size_t err_cap);

void mnn_engine_free_buf(float* buf);

void mnn_engine_destroy(MnnEngine* engine);

#ifdef __cplusplus
}
#endif
