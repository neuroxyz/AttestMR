#include <gtest/gtest.h>
#include "parser.h"

TEST(Parser, ParsesNumbers) {
  EXPECT_EQ(parse("42"), 42);
}
