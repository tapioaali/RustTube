# Big Sur system Ruby (2.6); no GitHub credentials or external gems needed.
require 'digest'
require 'fileutils'
require 'json'
require 'rubygems/package'
require 'tmpdir'
require 'zlib'

module RustTubeDev
  REPO = 'tapioaali/RustTube'.freeze
  API = "https://api.github.com/repos/#{REPO}".freeze
  PREFIX = 'dev-macos-intel-'.freeze
  ARCHIVE = 'RustTube-macos-x86_64.tar.gz'.freeze
  CHECKSUM = 'SHA256SUMS'.freeze
  MANIFEST = 'dev-manifest.json'.freeze
  NAMES = [ARCHIVE, CHECKSUM, MANIFEST].freeze
  SHA = /\A[0-9a-f]{40}\z/
  HASH = /\A[0-9a-f]{64}\z/
  MAX_ARCHIVE = 256 * 1024 * 1024
  ROOT = 'RustTube.app'.freeze
  RESOURCES = "#{ROOT}/Contents/Resources".freeze
  FILES = [
    "#{ROOT}/Contents/Info.plist", "#{ROOT}/Contents/MacOS/rusttube",
    *%w[LICENSE LICENSE-ExoPlayer-Apache-2.0 LICENSE-SmartTube-MIT SOURCE_SHA rusttube.icns].map { |n| "#{RESOURCES}/#{n}" }
  ].freeze
  DIRECTORIES = [ROOT, "#{ROOT}/Contents", "#{ROOT}/Contents/MacOS", RESOURCES].freeze

  def self.fetch(url, path, limit)
    # Avoid user curl config and credentials. Bound even chunked responses,
    # which older versions of curl do not cap with --max-filesize alone.
    command = ['/usr/bin/curl', '-q', '--silent', '--show-error', '--fail',
               '--proto', '=https', '--proto-redir', '=https', '--location',
               '--max-redirs', '4', '--connect-timeout', '10', '--max-time', '180',
               '--max-filesize', limit.to_s, url]
    File.open(path, 'wb', 0o600) do |out|
      IO.popen(command, 'rb') do |input|
        while (chunk = input.read(64 * 1024))
          raise "response exceeds #{limit} bytes" if out.pos + chunk.bytesize > limit
          out.write(chunk)
        end
      end
      raise "download failed: #{url}" unless $?.success?
    end
  end

  def self.read_json(url, work, limit = 8 * 1024 * 1024)
    path = File.join(work, 'response.json')
    fetch(url, path, limit)
    JSON.parse(File.read(path))
  end

  def self.discover(work)
    releases = []
    20.times do |index|
      page = read_json("#{API}/releases?per_page=100&page=#{index + 1}", work)
      raise 'invalid releases page' unless page.is_a?(Array) && page.size <= 100
      releases.concat(page)
      break if page.size < 100
      raise 'release pagination limit exceeded' if index == 19
    end

    candidates = releases.map do |release|
      tag = release['tag_name']
      next unless tag.is_a?(String) && tag.start_with?(PREFIX) &&
                  release['draft'] == false && release['prerelease'] == true
      sha = tag.delete_prefix(PREFIX)
      next unless SHA.match?(sha)
      assets = release['assets']
      next unless assets.is_a?(Array) && assets.size == NAMES.size &&
                  assets.all? { |a| a.is_a?(Hash) && NAMES.include?(a['name']) } &&
                  assets.map { |a| a['name'] }.sort == NAMES.sort
      next unless assets.all? { |a| a['state'] == 'uploaded' }
      base = "https://github.com/#{REPO}/releases/download/#{tag}"
      assets = assets.each_with_object({}) do |asset, by_name|
        name = asset['name']
        limit = name == ARCHIVE ? MAX_ARCHIVE : 4096
        unless asset['size'].is_a?(Integer) && asset['size'].between?(1, limit) &&
               asset['browser_download_url'] == "#{base}/#{name}" &&
               asset['digest'].is_a?(String) && HASH.match?(asset['digest'].delete_prefix('sha256:')) &&
               asset['digest'].start_with?('sha256:')
          raise "invalid asset metadata for #{tag}/#{name}"
        end
        by_name[name] = asset
      end
      path = fetch_asset(assets.fetch(MANIFEST), work)
      manifest = JSON.parse(File.read(path))
      archive = assets.fetch(ARCHIVE)
      unless manifest['schema'] == 1 && manifest['channel'] == 'dev-macos-intel' &&
             manifest['sha'] == sha && manifest['target'] == 'x86_64-apple-darwin' &&
             manifest['minimum_os'] == '11.0' && manifest['sequence'].is_a?(Integer) &&
             manifest['sequence'] > 0 &&
             manifest['asset'] == { 'name' => ARCHIVE, 'size' => archive['size'],
                                    'sha256' => archive['digest'].delete_prefix('sha256:') }
        raise "invalid build manifest for #{tag}"
      end
      [manifest, assets]
    end.compact
    raise 'no complete public Intel Dev release' if candidates.empty?
    manifests = candidates.map(&:first)
    unless manifests.map { |m| m['sha'] }.uniq.size == manifests.size &&
           manifests.map { |m| m['sequence'] }.uniq.size == manifests.size
      raise 'ambiguous Dev release ordering; retry discovery'
    end
    [candidates.max_by { |manifest, _| manifest['sequence'] }, manifests]
  end

  def self.fetch_asset(asset, work)
    path = File.join(work, asset.fetch('name'))
    fetch(asset.fetch('browser_download_url'), path, asset.fetch('size'))
    unless File.size(path) == asset['size'] &&
           "sha256:#{Digest::SHA256.file(path).hexdigest}" == asset['digest']
      raise "size or checksum mismatch: #{asset['name']}"
    end
    path
  end

  def self.verify_archive(path, sha)
    seen = []
    File.open(path, 'rb') do |raw|
      gzip = Zlib::GzipReader.new(raw)
      Gem::Package::TarReader.new(gzip) do |tar|
        tar.each do |entry|
          name = entry.header.name
          raise 'unexpected extended archive name' unless entry.header.prefix.empty?
          if entry.directory?
            name = name.delete_suffix('/')
            valid = DIRECTORIES.include?(name) && entry.header.size.zero?
          else
            valid = ['0', ''].include?(entry.header.typeflag) && FILES.include?(name) &&
                    entry.header.size.between?(1, MAX_ARCHIVE) &&
                    (entry.header.mode & 0o7000).zero?
          end
          raise "unsafe or duplicate archive entry: #{name.inspect}" unless valid && !seen.include?(name)
          seen << name
          if name == "#{RESOURCES}/SOURCE_SHA" && entry.read(42) != "#{sha}\n"
            raise 'embedded source revision mismatch'
          end
        end
      end
      # Read to EOF to validate the gzip trailer, without accepting hidden tar entries.
      trailing = gzip.read(64 * 1024)
      raise 'unexpected trailing archive data' if trailing && (trailing.bytesize == 64 * 1024 || trailing.match?(/[^\x00]/n))
      unless (gzip.unused || '').empty? && raw.eof?
        raise 'unexpected concatenated gzip stream'
      end
      gzip.finish
    end
    raise 'missing expected bundle members' unless seen.sort == (FILES + DIRECTORIES).sort
  end

  def self.helper(*args)
    ['/bin/bash', File.join(__dir__, 'deploy-bigsur-remote.sh'), *args]
  end

  def self.update_needed?(installed, manifest, known, work)
    sha = manifest.fetch('sha')
    return false if installed == sha
    return true if installed == 'none'

    old = known.find { |item| item['sha'] == installed }
    if old
      raise 'refusing downgrade' unless old['sequence'] < manifest['sequence']
    else
      # Migrate an exact legacy CURRENT_COMMIT only when GitHub confirms
      # that it is an ancestor of the selected build.
      comparison = read_json("#{API}/compare/#{installed}...#{sha}?per_page=1", work)
      unless comparison['status'] == 'ahead' && comparison.dig('merge_base_commit', 'sha') == installed
        raise 'unknown or newer installed revision; refusing replacement'
      end
    end
    true
  end

  def self.run(args)
    raise 'Intel macOS 11 or later is required' unless RUBY_PLATFORM.include?('darwin') &&
      `/usr/bin/uname -m`.strip == 'x86_64' &&
      `/usr/bin/sw_vers -productVersion`.split('.').first.to_i >= 11
    unless args.empty?
      action = { '--status' => 'status', '--rollback' => 'rollback', '--recover' => 'recover' }[args.first]
      raise 'usage: Update RustTube.command [--status|--rollback|--recover]' unless action && args.size == 1
      exec(*helper(action))
    end
    status = IO.popen(helper('status'), &:read)
    raise 'could not inspect installed app' unless $?.success?
    raise 'run with --recover before updating' if status.lines.include?("RECOVERY_REQUIRED=yes\n")
    values = status.lines.map { |line| line.chomp.split('=', 2) }.select { |pair| pair.size == 2 }.to_h
    installed = values['CURRENT_COMMIT']
    if values['CURRENT_EXISTS'] == 'no'
      installed = 'none'
    elsif values['CURRENT_EXISTS'] != 'yes' || !installed.is_a?(String) || !SHA.match?(installed)
      raise 'unrecognized installed RustTube Dev app; use --status and preserve the bundle'
    end
    cache = File.expand_path('~/Library/Caches')
    FileUtils.mkdir_p(cache)
    Dir.mktmpdir('rusttube-deploy.', cache) do |work|
      (manifest, assets), known = discover(work)
      sha = manifest.fetch('sha')
      unless update_needed?(installed, manifest, known, work)
        puts "RustTube Dev is current (#{sha})"
        return
      end
      tag_ref = read_json("#{API}/git/ref/tags/#{PREFIX}#{sha}", work)
      unless tag_ref.dig('object', 'type') == 'commit' && tag_ref.dig('object', 'sha') == sha
        raise 'release tag does not resolve to the selected source revision'
      end
      archive = fetch_asset(assets.fetch(ARCHIVE), work)
      sums = fetch_asset(assets.fetch(CHECKSUM), work)
      expected = "#{manifest.fetch('asset').fetch('sha256')}  #{ARCHIVE}\n"
      raise 'release checksum file does not match manifest' unless File.binread(sums) == expected
      verify_archive(archive, sha)
      File.write(File.join(work, ARCHIVE + '.sha256'), expected)
      raise 'local update failed; inspect --status' unless system(*helper(
        'deploy', '--stage', work, '--archive-name', ARCHIVE, '--commit', sha,
        '--expect-current', installed, '--launch', '1'
      ))
    end
  end
end

if $PROGRAM_NAME == __FILE__
  begin
    RustTubeDev.run(ARGV)
  rescue StandardError => error
    warn "RustTube Dev update stopped: #{error}"
    exit 1
  end
end
