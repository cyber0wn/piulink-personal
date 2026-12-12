"""Prepare the pinned Sunshine sender to use Rust video block assembly."""
from pathlib import Path
import sys


def integrate(code):
    start = code.index("      auto payload_size = payload.size();", code.index("static fec_t encode("))
    end = code.index("      return {", start)
    code = code[:start] + """      PlVideoBlock plan {};
      if (!pl_video_block_plan(payload.size(), blocksize, fecpercentage, minparityshards, &plan))
        throw std::runtime_error("Invalid video FEC geometry");
      const auto data_shards = plan.data;
      const auto nr_shards = plan.data + plan.parity;
      fecpercentage = plan.percentage;
      util::buffer_t<char> shards {plan.scratch_bytes};
      util::buffer_t<uint8_t *> shards_p {nr_shards};
      // All payload views here refer to the sender's writable packetized frame.
      if (!pl_video_block_fill(reinterpret_cast<uint8_t *>(const_cast<char *>(payload.data())), payload.size(),
                               blocksize, plan.parity, reinterpret_cast<uint8_t *>(shards.begin()), shards.size(),
                               shards_p.begin(), nr_shards))
        throw std::runtime_error("Failed to prepare video FEC shards");
      std::vector<platf::buffer_descriptor_t> payload_buffers;
      payload_buffers.reserve(2);
      payload_buffers.emplace_back(payload.data(), plan.aligned_bytes);
      payload_buffers.emplace_back(shards.begin(), shards.size());

""" + code[end:]
    anchor = "          auto peer_address = session->video.peer.address();"
    if code.count(anchor) != 1:
        raise ValueError("Unknown Sunshine video sender call site")
    code = code.replace(anchor, """          if (packet->frame_index() == 1 && blockIndex == 0)
            BOOST_LOG(info) << "Rust video FEC first block: data=" << shards.data_shards
                            << " parity=" << shards.size() - shards.data_shards;
""" + anchor)
    return '#include "video_block.h"\n' + code


if __name__ == "__main__":
    src, out = map(Path, sys.argv[1:])
    out.write_text(integrate(src.read_text()))
