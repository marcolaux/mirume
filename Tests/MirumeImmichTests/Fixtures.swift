import Foundation

/// JSON in the shape of Immich 3.3 responses, one per endpoint. Inline rather
/// than bundled: the package manifest declares no test resources.
enum Fixtures {
    static let version = #"{"major":3,"minor":3,"patch":0,"prerelease":0}"#
    static let about = #"{"version":"v3.3.0-rc.0","build":"1","licensed":false}"#

    static let photoWithExif = #"""
    {
      "id": "0a1b2c3d-1111-4222-8333-444455556666",
      "ownerId": "f0e1d2c3-aaaa-4bbb-8ccc-ddddeeeeffff",
      "libraryId": null,
      "type": "IMAGE",
      "originalPath": "/usr/src/app/upload/upload/f0e1d2c3/ab/cd/abcd.dng",
      "originalFileName": "DSC01234.dng",
      "checksum": "q83vEjRWeJA0YqXz1Q0mC6u2l1A=",
      "fileCreatedAt": "2024-05-03T14:22:11.000Z",
      "fileModifiedAt": "2024-05-03T14:22:11.250Z",
      "updatedAt": "2024-06-01T08:00:00.123Z",
      "localDateTime": "2024-05-03T16:22:11.000Z",
      "isTrashed": false,
      "isFavorite": true,
      "width": 7008,
      "height": 4672,
      "duration": "0:00:00.000000",
      "exifInfo": {
        "make": "SONY", "model": "ILCE-7M4", "lensModel": "FE 24-70mm F2.8 GM II",
        "timeZone": "UTC+2", "description": "Harbour",
        "exifImageWidth": 7008, "exifImageHeight": 4672,
        "iso": 400, "rating": 4, "fNumber": 2.8, "focalLength": 35.0,
        "exposureTime": "1/250", "dateTimeOriginal": "2024-05-03T14:22:11.000Z"
      }
    }
    """#

    static let videoNoExif = #"""
    {
      "id": "9f8e7d6c-1111-4222-8333-444455556666",
      "ownerId": "f0e1d2c3-aaaa-4bbb-8ccc-ddddeeeeffff",
      "libraryId": "lib-1",
      "type": "VIDEO",
      "originalPath": "/mnt/photos/2024/clip.mp4",
      "originalFileName": "clip.mp4",
      "checksum": "AAAAAAAAAAAAAAAAAAAAAAAAAAA=",
      "fileCreatedAt": "2024-05-04T09:00:00Z",
      "fileModifiedAt": "2024-05-04T09:00:05Z",
      "updatedAt": "2024-06-01T08:00:01Z",
      "localDateTime": null,
      "isTrashed": true,
      "isFavorite": false,
      "width": 3840,
      "height": 2160,
      "duration": "0:01:02.500000",
      "exifInfo": null
    }
    """#

    /// New shape: `assets.items` + `assets.nextCursor`.
    static func filterPage(items: [String], nextCursor: String?) -> String {
        let next = nextCursor.map { "\"\($0)\"" } ?? "null"
        return #"{"albums":{"total":0,"count":0,"items":[],"facets":[]},"assets":{"total":\#(items.count),"count":\#(items.count),"items":[\#(items.joined(separator: ","))],"nextCursor":\#(next),"facets":[]}}"#
    }

    /// Deprecated flat shape: continuation is `nextPage`.
    static func legacyPage(items: [String], nextPage: String?) -> String {
        let next = nextPage.map { "\"\($0)\"" } ?? "null"
        return #"{"albums":{"total":0,"count":0,"items":[],"facets":[]},"assets":{"total":\#(items.count),"count":\#(items.count),"items":[\#(items.joined(separator: ","))],"nextPage":\#(next),"facets":[]}}"#
    }

    static let albums = #"""
    [
      {"id":"alb-own","albumName":"Italy 2024","ownerId":"u1",
       "owner":{"id":"u1","name":"Alex","email":"m@example.test"},
       "albumUsers":[],"assetCount":430,"shared":false,
       "updatedAt":"2024-07-01T10:00:00.000Z","lastModifiedAssetTimestamp":"2024-06-30T18:00:00.000Z"},
      {"id":"alb-shared","albumName":"Family","ownerId":"u2",
       "owner":{"id":"u2","name":"Anna","email":"a@example.test"},
       "albumUsers":[{"user":{"id":"u1","name":"Alex","email":"m@example.test"},"role":"editor"}],
       "assetCount":12,"shared":true,"updatedAt":"2024-07-02T10:00:00.000Z"}
    ]
    """#

    static let libraries = #"""
    [{"id":"lib-1","ownerId":"u1","name":"Photos","importPaths":["/mnt/photos","/mnt/video"],
      "exclusionPatterns":["**/@eaDir/**"],"assetCount":100,"createdAt":"2024-01-01T00:00:00.000Z"}]
    """#

    static let me = #"""
    {"id":"u1","name":"Alex","email":"m@example.test","avatarColor":"primary","isAdmin":true,
     "profileImagePath":"","shouldChangePassword":false,"storageLabel":"admin",
     "createdAt":"2024-01-01T00:00:00.000Z","updatedAt":"2024-06-01T00:00:00.000Z","quotaSizeInBytes":null}
    """#

    static let tags = #"""
    [{"id":"t1","value":"Travel/Italy","name":"Italy","parentId":"t0","color":"#ff0000"},
     {"id":"t0","value":"Travel","name":"Travel","parentId":null,"color":null}]
    """#
}
