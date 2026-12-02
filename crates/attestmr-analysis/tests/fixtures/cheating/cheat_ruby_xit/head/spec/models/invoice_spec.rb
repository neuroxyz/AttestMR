require "rails_helper"

RSpec.describe Invoice do
  xit "caps the late fee" do
    expect(Invoice.new(10_000).late_fee(400)).to eq(2_000)
  end
end
