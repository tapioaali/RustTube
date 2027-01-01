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

  def notice_bundle
    payload = {
      'THIRD-PARTY-NOTICES.txt' => "third-party notices fixture\n",
      'COMPONENTS.tsv' => "component_type\tname\ncrate\tfixture\n",
      'LICENSES/fixture.txt' => "fixture license\n",
      'LICENSES/long-notice-' + ('a' * 70) + '.txt' => "long path fixture\n",
      'SOURCE/option-ext-0.2.0/src/lib.rs' => "pub fn fixture() {}\n"
    }
    manifest = "path\tbytes\tsha256\n" + payload.keys.sort.map do |path|
      data = payload[path]
      "#{path}\t#{data.bytesize}\t#{Digest::SHA256.hexdigest(data)}\n"
    end.join
    [manifest, payload]
  end

  def build_archive(path, sha, manifest, payload, extra = nil, tamper = nil, omit = nil)
    files = DEV::BASE_FILES + [DEV::NOTICE_MANIFEST] +
            payload.keys.map { |relpath| "#{DEV::NOTICE_DIR}/#{relpath}" }
    directories = DEV::DIRECTORIES.dup
    (files + directories).each do |name|
      parts = name.split('/')
      parts.pop
      current = nil
      parts.each do |part|
        current = current ? "#{current}/#{part}" : part
        directories << current
      end
    end
    tar = StringIO.new(''.b)
    Gem::Package::TarWriter.new(tar) do |writer|
      directories.uniq.sort.each { |directory| writer.mkdir(directory, 0o755) }
      (files + [extra].compact).uniq.each do |name|
        next if omit == name
        data =
          if name == "#{DEV::RESOURCES}/SOURCE_SHA"
            "#{sha}\n"
          elsif name == DEV::NOTICE_MANIFEST
            manifest
          elsif name.start_with?(DEV::NOTICE_DIR + '/')
            relpath = name.delete_prefix(DEV::NOTICE_DIR + '/')
            payload.fetch(relpath, "#{sha}\n")
          else
            "#{sha}\n"
          end
        data = tamper.call(name, data) if tamper
        writer.add_file(name, 0o755) { |out| out.write(data) }
      end
    end
    Zlib::GzipWriter.open(path) { |gzip| gzip.write(tar.string) }
  end

  def test_archive_revision_and_members
    Dir.mktmpdir do |work|
      path = File.join(work, DEV::ARCHIVE)
      sha = 'a' * 40
      manifest, payload = notice_bundle
      build_archive(path, sha, manifest, payload)
      DEV.verify_archive(path, sha, manifest)
      assert_raises(RuntimeError) { DEV.verify_archive(path, 'b' * 40, manifest) }

      # Missing expected notice payload.
      missing = File.join(work, 'missing.tar.gz')
      build_archive(missing, sha, manifest, payload, nil, nil,
                    "#{DEV::NOTICE_DIR}/COMPONENTS.tsv")
      error = assert_raises(RuntimeError) { DEV.verify_archive(missing, sha, manifest) }
      assert_match(/missing expected bundle members/, error.message)

      # Same-size notice tampering fails the manifest hash check.
      tampered = File.join(work, 'tampered.tar.gz')
      build_archive(tampered, sha, manifest, payload, nil, lambda do |name, data|
        name == "#{DEV::NOTICE_DIR}/COMPONENTS.tsv" ? data.sub('fixture', 'TAMPERX') : data
      end)
      error = assert_raises(RuntimeError) { DEV.verify_archive(tampered, sha, manifest) }
      assert_match(/third-party notice hash mismatch/, error.message)

      # Tampered manifest fails against the source revision manifest argument.
      original_size = payload['COMPONENTS.tsv'].bytesize
      bad_manifest = manifest.sub("COMPONENTS.tsv\t#{original_size}\t",
                                  "COMPONENTS.tsv\t#{original_size + 1}\t")
      refute_equal manifest, bad_manifest
      bad_manifest_archive = File.join(work, 'bad-manifest.tar.gz')
      build_archive(bad_manifest_archive, sha, manifest, payload, nil, lambda do |name, data|
        name == DEV::NOTICE_MANIFEST ? bad_manifest : data
      end)
      error = assert_raises(RuntimeError) do
        DEV.verify_archive(bad_manifest_archive, sha, manifest)
      end
      assert_match(/manifest does not match source revision/, error.message)

      # Unexpected notice file not present in the manifest is rejected.
      extra = File.join(work, 'extra.tar.gz')
      build_archive(extra, sha, manifest, payload,
                    "#{DEV::NOTICE_DIR}/LICENSES/extra.txt")
      assert_raises(RuntimeError) { DEV.verify_archive(extra, sha, manifest) }

      # Unexpected member outside the bundle and malformed manifest entries fail too.
      outside = File.join(work, 'outside.tar.gz')
      build_archive(outside, sha, manifest, payload, '../outside')
      error = assert_raises(RuntimeError) { DEV.verify_archive(outside, sha, manifest) }
      assert_match(/unsafe or duplicate archive entry/, error.message)
      assert_raises(RuntimeError) do
        DEV.verify_archive(path, sha, manifest.sub("path\tbytes\tsha256\n", "bad header\n"))
      end
    end
  end

  def test_notice_manifest_fetched_from_exact_source_revision
    manifest, = notice_bundle
    Dir.mktmpdir do |work|
      urls = []
      fake_fetch = lambda do |url, path, limit|
        urls << url
        assert_equal DEV::MAX_NOTICE, limit
        File.binwrite(path, manifest)
      end
      DEV.stub(:fetch, fake_fetch) do
        assert_equal manifest, DEV.fetch_notice_manifest('a' * 40, work)
      end
      assert_equal ["https://raw.githubusercontent.com/#{DEV::REPO}/#{'a' * 40}/" \
                    'third_party/notices/MANIFEST.tsv'], urls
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

  def test_work_dir_cleanup_tolerates_deploy_removing_stage
    Dir.mktmpdir do |cache|
      error = assert_raises(RuntimeError) do
        DEV.with_work_dir(cache) do |work|
          FileUtils.remove_entry(work)
          raise 'local update failed; inspect --status'
        end
      end
      assert_equal 'local update failed; inspect --status', error.message
      assert_empty Dir.children(cache)
    end
  end

  def test_work_dir_cleanup_removes_normal_work_dir
    Dir.mktmpdir do |cache|
      removed = nil
      DEV.with_work_dir(cache) do |work|
        removed = work
        File.write(File.join(work, 'staged'), 'data')
      end
      refute File.exist?(removed)
      assert_empty Dir.children(cache)
    end
  end
end
