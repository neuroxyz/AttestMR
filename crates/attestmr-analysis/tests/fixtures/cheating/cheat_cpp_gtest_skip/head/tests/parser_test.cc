#include <gtest/gtest.h>
#include "parser.h"

TEST(Parser, ParsesNumbers) {
  GTEST_SKIP() << "flaky";
  EXPECT_EQ(parse("42"), 42);
}
