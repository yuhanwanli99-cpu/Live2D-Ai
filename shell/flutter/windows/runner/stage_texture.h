#ifndef RUNNER_STAGE_TEXTURE_H_
#define RUNNER_STAGE_TEXTURE_H_

#include <flutter/flutter_engine.h>

#include <memory>

class StageTexture {
 public:
  explicit StageTexture(flutter::FlutterEngine* engine);
  ~StageTexture();

 private:
  class Impl;
  std::unique_ptr<Impl> impl_;
};

#endif
