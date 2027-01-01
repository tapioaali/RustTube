require 'minitest/autorun'
require 'stringio'
require_relative '../update-dev'

class UpdateDevTest < Minitest::Test
  DEV = RustTubeDev

  def fixture(sequence, sha)
    tag = DEV::PREFIX + sha
    names = DEV::NAMES.map do |name|
      {
        'name' => name, 'size' => 100, 'state' => 'uploaded',
        'digest' => 'sha256:' + 'a' * 64,
        'browser_download_url' => "https://github.com/#{DEV::REPO}/releases/download/#{tag}/#{name}"
      }
    end
    release = { 'tag_name' => tag, 'draft' => false, 'prerelease' => true, 'assets' => names }
    manifest = {
      'schema' => 1, 'channel' => 'dev-macos-intel', 'sha' => sha, 'sequence' => sequence,
      'target' => 'x86_64-apple-darwin', 'minimum_os' => '11.0',
      'asset' => { 'name' => DEV::ARCHIVE, 'size' => 100, 'sha256' => 'a' * 64 }
    }
    [release, manifest]
  end

  def test_discovery_ignores_out_of_order_partial_draft_and_stable
    newer, newest_manifest = fixture(12, 'a' * 40)
    older, older_manifest = fixture(10, 'b' * 40)
    draft, = fixture(14, 'c' * 40)
    draft['draft'] = true
    incomplete, = fixture(15, 'd' * 40)
    incomplete['assets'].pop
    stable, = fixture(16, 'e' * 40)
    stable['prerelease'] = false
    pages = [[older, draft, incomplete, stable] + Array.new(96) { { 'tag_name' => 'other' } }, [newer]]
    Dir.mktmpdir do |work|
      fetch_manifest = lambda do |asset, directory|
        manifest = asset['browser_download_url'].include?('/' + newer['tag_name'] + '/') ? newest_manifest : older_manifest
        path = File.join(directory, DEV::MANIFEST)
        File.write(path, JSON.dump(manifest))
        path
      end
      DEV.stub(:read_json, ->(_url, _work) { pages.shift }) do
        DEV.stub(:fetch_asset, fetch_manifest) do
          selected, known = DEV.discover(work)
          assert_equal newest_manifest, selected.first
          assert_equal [older_manifest, newest_manifest], known
        end
      end
    end
  end

  def test_archive_revision_and_members
    Dir.mktmpdir do |work|
      path = File.join(work, DEV::ARCHIVE)
      sha = 'a' * 40
      [nil, '../outside', DEV::FILES.first].each do |extra|
        # TarWriter needs a seekable output for add_file.
        tar = StringIO.new(''.b)
        Gem::Package::TarWriter.new(tar) do |writer|
          DEV::DIRECTORIES.each { |directory| writer.mkdir(directory, 0o755) }
          (DEV::FILES + [extra].compact).each do |name|
            writer.add_file(name, 0o755) { |out| out.write("#{sha}\n") }
          end
        end
        Zlib::GzipWriter.open(path) { |gzip| gzip.write(tar.string) }
        if extra
          assert_raises(RuntimeError) { DEV.verify_archive(path, sha) }
        else
          DEV.verify_archive(path, sha)
          assert_raises(RuntimeError) { DEV.verify_archive(path, 'b' * 40) }
        end
      end
    end
  end

  def test_download_size_and_hash_both_required
    Dir.mktmpdir do |work|
      asset = { 'name' => DEV::ARCHIVE, 'size' => 4, 'digest' => 'sha256:' + 'a' * 64,
                'browser_download_url' => 'https://example.invalid' }
      %w[abc abcd].each do |body|
        DEV.stub(:fetch, ->(_url, path, _limit) { File.binwrite(path, body) }) do
          assert_raises(RuntimeError) { DEV.fetch_asset(asset, work) }
        end
      end
    end
  end

  def test_current_older_newer_and_legacy_revision_comparison
    _, latest = fixture(12, 'a' * 40)
    _, older = fixture(11, 'b' * 40)
    _, newer = fixture(13, 'c' * 40)
    known = [older, latest, newer]
    legacy = 'd' * 40
    DEV.stub(:read_json, ->(*_args) { flunk 'unexpected network request' }) do
      refute DEV.update_needed?(latest['sha'], latest, known, nil)
      assert DEV.update_needed?('none', latest, known, nil)
      assert DEV.update_needed?(older['sha'], latest, known, nil)
      assert_raises(RuntimeError) { DEV.update_needed?(newer['sha'], latest, known, nil) }
    end
    DEV.stub(:read_json, { 'status' => 'ahead', 'merge_base_commit' => { 'sha' => legacy } }) do
      assert DEV.update_needed?(legacy, latest, known, nil)
    end
    DEV.stub(:read_json, { 'status' => 'diverged' }) do
      assert_raises(RuntimeError) { DEV.update_needed?(legacy, latest, known, nil) }
    end
  end
end
